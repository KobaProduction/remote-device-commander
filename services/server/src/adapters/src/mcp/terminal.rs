//! Terminal presentation over the shared, authorized application control port.
use super::{McpTools, failed, mapped_error};
use rdc_server_application::{
    control::OutputSnapshot,
    terminals::{TerminalError, TerminalSession, TerminalState},
};
use rdc_server_domain::{DeviceUuid, PrincipalRef, route::TerminalSessionUuid};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

const MAX_WAIT_MS: u32 = 3000;
const QUERY_BUDGET: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
pub(super) enum Position {
    Cursor(u64),
    Tail(u32),
}

#[derive(Clone, Copy)]
pub(super) struct ReadOptions {
    position: Position,
    maximum: u32,
    wait: Duration,
}

impl ReadOptions {
    pub(super) fn parse(
        cursor: Option<&str>,
        tail_lines: Option<u32>,
        max_bytes: Option<u32>,
        timeout_ms: Option<u32>,
        default_wait_ms: u32,
    ) -> Result<Self, TerminalError> {
        let maximum = max_bytes.unwrap_or(4096);
        if !(4..=8192).contains(&maximum) {
            return Err(TerminalError::InvalidInput);
        }
        let position = match (cursor, tail_lines) {
            (None, Some(lines)) if (1..=1000).contains(&lines) => Position::Tail(lines),
            (_, Some(_)) => return Err(TerminalError::InvalidInput),
            (cursor, None) => Position::Cursor(
                cursor
                    .unwrap_or("0")
                    .parse()
                    .map_err(|_| TerminalError::InvalidInput)?,
            ),
        };
        Ok(Self {
            position,
            maximum,
            wait: Duration::from_millis(u64::from(
                timeout_ms.unwrap_or(default_wait_ms).min(MAX_WAIT_MS),
            )),
        })
    }

    pub(super) fn with_cursor(mut self, cursor: u64) -> Self {
        self.position = Position::Cursor(cursor);
        self
    }

    fn cursor(self, session: &TerminalSession) -> u64 {
        match self.position {
            Position::Cursor(cursor) => cursor,
            Position::Tail(_) => session
                .output_end
                .saturating_sub(u64::from(self.maximum))
                .max(session.retained_base),
        }
    }
}

pub(super) fn session_payload(device: DeviceUuid, session: &TerminalSession) -> Value {
    json!({
        "device_id": device.value(),
        "sid": session.terminal_session_uuid.value(),
        "os_pid": session.os_pid.to_string(),
        "state": match session.state {
            TerminalState::Running => "running",
            TerminalState::Exited => "exited",
            TerminalState::Terminated => "terminated",
        },
        "exit_code": session.exit_code,
        "retained_base": session.retained_base.to_string(),
        "output_end": session.output_end.to_string(),
        "output_complete": session.output_complete,
    })
}

pub(super) fn terminal_failure(error: TerminalError) -> rmcp::model::CallToolResult {
    if let TerminalError::CursorGap {
        retained_base,
        output_end,
    } = error
    {
        return failed(
            json!({
                "error": "CURSOR_GAP",
                "retained_base": retained_base.to_string(),
                "output_end": output_end.to_string(),
                "message": "Earlier output expired; resume with retained_base or request a tail."
            })
            .to_string(),
        );
    }
    failed(mapped_error(error))
}

/// Keep a trailing incomplete UTF-8 character for the next page. Invalid
/// complete sequences are preserved in the optional lossless binary payload.
fn complete_prefix(data: &[u8], final_page: bool) -> usize {
    if final_page {
        return data.len();
    }
    let mut consumed = 0;
    while let Err(error) = std::str::from_utf8(&data[consumed..]) {
        consumed += error.valid_up_to();
        if let Some(length) = error.error_len() {
            consumed += length;
        } else {
            return consumed;
        }
    }
    data.len()
}

fn tail_start(data: &[u8], lines: u32) -> usize {
    let end = data
        .len()
        .saturating_sub(usize::from(data.last() == Some(&b'\n')));
    let mut found = 0;
    for (index, byte) in data[..end].iter().enumerate().rev() {
        if *byte == b'\n' {
            found += 1;
            if found == lines {
                return index + 1;
            }
        }
    }
    0
}

struct RenderedPage {
    payload: Value,
    ready: bool,
}

fn render_page(
    device: DeviceUuid,
    session: &TerminalSession,
    output: &OutputSnapshot,
    position: Position,
) -> RenderedPage {
    let received_end = output.offset + output.data.len() as u64;
    let final_page = session.output_complete == Some(true) && received_end == output.output_end;
    let length = complete_prefix(&output.data, final_page);
    let complete = &output.data[..length];
    let (start, truncated) = match position {
        Position::Cursor(_) => (0, false),
        Position::Tail(lines) => {
            let start = tail_start(complete, lines);
            let aligned = if start == 0 && output.offset > 0 {
                complete
                    .iter()
                    .take_while(|byte| (**byte & 0xC0) == 0x80)
                    .count()
            } else {
                start
            };
            (aligned, start == 0 && output.offset > 0)
        }
    };
    let bytes = &complete[start..];
    let next = output.offset + length as u64;
    let mut payload = session_payload(device, session);
    payload["offset"] = json!((output.offset + start as u64).to_string());
    payload["next_cursor"] = json!(next.to_string());
    payload["retained_base"] = json!(output.retained_base.to_string());
    payload["output_end"] = json!(output.output_end.to_string());
    payload["more_output"] = json!(next < output.output_end);
    payload["truncated"] = json!(truncated);
    payload["text"] = json!(String::from_utf8_lossy(bytes));
    if std::str::from_utf8(bytes).is_err() {
        use base64::Engine as _;
        payload["text_lossy"] = json!(true);
        payload["data_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
    }
    RenderedPage {
        payload,
        ready: length > 0 || final_page || matches!(position, Position::Tail(_)),
    }
}

impl McpTools {
    async fn terminal_sample(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        sid: TerminalSessionUuid,
        options: ReadOptions,
    ) -> Result<RenderedPage, TerminalError> {
        let session = self.terminals.inspect(caller, device, sid).await?;
        let cursor = options.cursor(&session);
        let output = self
            .terminals
            .read(caller, device, sid, cursor, options.maximum)
            .await?;
        Ok(render_page(device, &session, &output, options.position))
    }

    pub(super) async fn terminal_output(
        &self,
        caller: &PrincipalRef,
        device: DeviceUuid,
        sid: TerminalSessionUuid,
        options: ReadOptions,
    ) -> Result<Value, TerminalError> {
        let incarnation = self.inventory.grant_incarnation(caller, device).await?;
        let deadline = Instant::now() + options.wait;
        let mut page = tokio::time::timeout(
            QUERY_BUDGET,
            self.terminal_sample(caller, device, sid, options),
        )
        .await
        .map_err(|_| TerminalError::DeviceUnavailable)??;
        while !page.ready && Instant::now() < deadline {
            tokio::time::sleep_until((Instant::now() + POLL_INTERVAL).min(deadline)).await;
            self.inventory
                .require_incarnation(caller, device, incarnation)
                .await?;
            match tokio::time::timeout_at(
                deadline,
                self.terminal_sample(caller, device, sid, options),
            )
            .await
            {
                Ok(result) => page = result?,
                Err(_) => break,
            }
        }
        self.inventory
            .require_incarnation(caller, device, incarnation)
            .await?;
        Ok(page.payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn session() -> Result<TerminalSession, Box<dyn std::error::Error>> {
        Ok(TerminalSession {
            terminal_session_uuid: TerminalSessionUuid::new(Uuid::from_u128(2))?,
            os_pid: 123,
            state: TerminalState::Running,
            retained_base: 0,
            output_end: 5,
            exit_code: None,
            input_sequence: Some(0),
            output_complete: Some(false),
        })
    }

    #[test]
    fn cursor_preserves_a_split_cyrillic_character() -> Result<(), Box<dyn std::error::Error>> {
        let device = DeviceUuid::new(Uuid::from_u128(1))?;
        let session = session()?;
        let output = OutputSnapshot {
            offset: 0,
            data: vec![b'a', 0xD0],
            retained_base: 0,
            output_end: 5,
        };
        let page = render_page(device, &session, &output, Position::Cursor(0));
        assert_eq!(page.payload["text"], "a");
        assert_eq!(page.payload["next_cursor"], "1");
        assert_eq!(page.payload["more_output"], true);
        let output = OutputSnapshot {
            offset: 1,
            data: "Пр".as_bytes().to_vec(),
            retained_base: 0,
            output_end: 5,
        };
        let page = render_page(device, &session, &output, Position::Cursor(1));
        assert_eq!(page.payload["text"], "Пр");
        assert_eq!(page.payload["next_cursor"], "5");
        assert!(page.payload.get("data_base64").is_none());
        Ok(())
    }

    #[test]
    fn final_invalid_bytes_remain_recoverable() -> Result<(), Box<dyn std::error::Error>> {
        let device = DeviceUuid::new(Uuid::from_u128(1))?;
        let mut session = session()?;
        session.state = TerminalState::Exited;
        session.exit_code = Some(7);
        session.output_complete = Some(true);
        let output = OutputSnapshot {
            offset: 0,
            data: vec![0xD0],
            retained_base: 0,
            output_end: 1,
        };
        let page = render_page(device, &session, &output, Position::Cursor(0));
        assert_eq!(page.payload["next_cursor"], "1");
        assert_eq!(page.payload["data_base64"], "0A==");
        assert_eq!(page.payload["text_lossy"], true);
        assert_eq!(page.payload["exit_code"], 7);
        Ok(())
    }

    #[test]
    fn tail_handles_final_newline_and_bounded_prefix() {
        assert_eq!(tail_start(b"one\ntwo\nthree\n", 2), 4);
        assert_eq!(tail_start(b"one\ntwo\nthree", 2), 4);
        assert_eq!(tail_start(b"one\n", 2), 0);
        assert!(ReadOptions::parse(Some("0"), Some(1), None, None, 0).is_err());
    }
}
