//! Bounded replay outcomes for one authenticated route.
//! The high-water mark survives result eviction; a forgotten launch is never retried.
use crate::StartTerminal;
use remote_device_commander_domain::{Error, OperationUuid, TerminalSessionUuid};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const CAPACITY: usize = 128;
const RETENTION: Duration = Duration::from_mins(5);

type Outcome = Result<TerminalSessionUuid, Error>;

struct Record {
    operation_uuid: OperationUuid,
    request: StartTerminal,
    outcome: Outcome,
    recorded_at: Instant,
}

pub(super) enum Admission {
    New,
    Replay(Outcome),
}

pub(super) struct LaunchJournal {
    highest: u64,
    records: BTreeMap<u64, Record>,
}

impl LaunchJournal {
    pub(super) const fn new() -> Self {
        Self {
            highest: 0,
            records: BTreeMap::new(),
        }
    }

    pub(super) fn begin(
        &mut self,
        sequence: u64,
        operation_uuid: OperationUuid,
        request: &StartTerminal,
        now: Instant,
    ) -> Result<Admission, Error> {
        if sequence == 0 {
            return Err(Error::InvalidArgument);
        }
        self.records
            .retain(|_, record| now.saturating_duration_since(record.recorded_at) < RETENTION);
        if sequence <= self.highest {
            let record = self
                .records
                .get(&sequence)
                .ok_or(Error::OutcomeIndeterminate)?;
            return if record.operation_uuid == operation_uuid && record.request == *request {
                Ok(Admission::Replay(record.outcome))
            } else {
                Err(Error::OperationConflict)
            };
        }
        if self
            .records
            .values()
            .any(|record| record.operation_uuid == operation_uuid)
        {
            return Err(Error::OperationConflict);
        }
        validate(request)?;
        if self.records.len() >= CAPACITY {
            self.records.pop_first();
        }
        self.highest = sequence;
        self.records.insert(
            sequence,
            Record {
                operation_uuid,
                request: request.clone(),
                outcome: Err(Error::OutcomeIndeterminate),
                recorded_at: now,
            },
        );
        Ok(Admission::New)
    }

    pub(super) fn finish(&mut self, sequence: u64, outcome: Outcome, now: Instant) {
        if let Some(record) = self.records.get_mut(&sequence) {
            record.outcome = outcome;
            record.recorded_at = now;
        }
    }
}

fn validate(request: &StartTerminal) -> Result<(), Error> {
    if request.command.is_empty()
        || request.command.len() > 16384
        || request.shell.len() > 256
        || request.working_directory.len() > 4096
        || [&request.command, &request.shell, &request.working_directory]
            .iter()
            .any(|part| part.contains('\0'))
    {
        Err(Error::InvalidArgument)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_outcome_never_reopens_a_consumed_sequence() -> Result<(), Error> {
        let now = Instant::now();
        let request = StartTerminal {
            command: "fixture".into(),
            shell: "sh".into(),
            working_directory: ".".into(),
        };
        let operation = OperationUuid::new([1; 16])?;
        let mut journal = LaunchJournal::new();
        assert!(matches!(
            journal.begin(1, operation, &request, now)?,
            Admission::New
        ));
        journal.finish(1, Err(Error::OutcomeIndeterminate), now);
        let expired = now + RETENTION;
        assert!(matches!(
            journal.begin(1, operation, &request, expired),
            Err(Error::OutcomeIndeterminate)
        ));
        assert!(journal.records.is_empty());
        assert_eq!(journal.highest, 1);
        assert!(matches!(
            journal.begin(2, OperationUuid::new([2; 16])?, &request, expired)?,
            Admission::New
        ));
        Ok(())
    }
}
