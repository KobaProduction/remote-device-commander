//! Native PTY adapter; all process operations select owned terminal UUIDs.

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use remote_device_commander_application::terminal::{
    TerminalOutput, TerminalSnapshot, TerminalState,
};
use remote_device_commander_application::{StartTerminal, TerminalPort};
use remote_device_commander_domain::{Error, TerminalSessionUuid};
use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::sync::{
    Arc, Mutex, MutexGuard, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const ACTIVE_IDLE: Duration = Duration::from_mins(15);
const COMPLETED_RETENTION: Duration = Duration::from_mins(5);
const MAX_COMPLETED: usize = 4;
const MAX_RESOURCES: usize = 14;
const SUPERVISION_INTERVAL: Duration = Duration::from_millis(250);
const TERMINATION_WAIT: Duration = Duration::from_secs(2);

// portable-pty 0.9 calls the non-reentrant Unix getpwuid in both
// CommandBuilder::new and spawn_command's home/shell resolution. Independent
// adapter instances must share this guard; session-store locks are insufficient.
// Only preparation/spawn is serialized, never running PTY sessions or their I/O.
#[cfg(unix)]
static PTY_SPAWN_LOCK: Mutex<()> = Mutex::new(());

struct Output {
    bytes: VecDeque<u8>,
    end: u64,
    maximum: usize,
    failed: bool,
}
impl Output {
    fn append(&mut self, bytes: &[u8]) {
        self.end = self.end.saturating_add(bytes.len() as u64);
        for byte in bytes {
            if self.bytes.len() == self.maximum {
                self.bytes.pop_front();
            }
            self.bytes.push_back(*byte);
        }
    }
    fn read(&self, cursor: u64, maximum: usize) -> Result<Vec<u8>, Error> {
        let base = self.end - self.bytes.len() as u64;
        if cursor < base {
            return Err(Error::CursorGap);
        }
        if cursor > self.end {
            return Err(Error::InvalidArgument);
        }
        if self.failed {
            return Err(Error::Io);
        }
        let offset = usize::try_from(cursor - base).map_err(|_| Error::InvalidArgument)?;
        Ok(self
            .bytes
            .iter()
            .skip(offset)
            .take(maximum)
            .copied()
            .collect())
    }
}

struct OwnedTerminal {
    child: Box<dyn Child + Send + Sync>,
    os_pid: u32,
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    output: Arc<Mutex<Output>>,
    reader: Option<std::thread::JoinHandle<()>>,
    exit: Option<u32>,
    sequence: u64,
    last_input: Option<Vec<u8>>,
    input_unknown: bool,
    terminated: bool,
    last_activity: Instant,
    completed_at: Option<Instant>,
}
impl OwnedTerminal {
    fn poll(&mut self) -> Result<Option<u32>, Error> {
        if self.exit.is_none()
            && let Some(status) = self.child.try_wait().map_err(|_| Error::Io)?
        {
            self.exit = Some(status.exit_code());
            self.completed_at = Some(Instant::now());
            self.writer.take();
            self.master.take();
        }
        // Never block the supervisor on a PTY reader whose slave is still open.
        if self.reader.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(reader) = self.reader.take()
        {
            reader.join().map_err(|_| Error::Io)?;
        }
        Ok(self.exit)
    }

    fn request_stop(&mut self) -> Result<(), Error> {
        if self.poll()?.is_some() {
            return Ok(());
        }
        self.terminated = true;
        // The unreaped, owned child protects its PID from reuse. On Unix,
        // signal only its own verified session/process group, never an ambient PID.
        #[cfg(unix)]
        let result = stop_owned_group(self.os_pid);
        #[cfg(not(unix))]
        let result: Result<bool, Error> = Ok(false);
        if !result? && self.child.kill().is_err() && self.poll()?.is_none() {
            return Err(Error::Io);
        }
        self.writer.take();
        self.master.take();
        Ok(())
    }

    fn close(&mut self) -> Result<(), Error> {
        self.request_stop()?;
        let deadline = Instant::now() + TERMINATION_WAIT;
        while self.poll()?.is_none() {
            if Instant::now() >= deadline {
                return Err(Error::DeadlineExceeded);
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn removable(&self) -> bool {
        self.completed_at.is_some() && self.reader.is_none()
    }
}

#[cfg(unix)]
fn stop_owned_group(os_pid: u32) -> Result<bool, Error> {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::{Pid, getpgid, getsid};
    let pid = Pid::from_raw(i32::try_from(os_pid).map_err(|_| Error::Io)?);
    if pid.as_raw() <= 1 || getpgid(Some(pid)) != Ok(pid) || getsid(Some(pid)) != Ok(pid) {
        return Ok(false);
    }
    match killpg(pid, Signal::SIGKILL) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(_) => Err(Error::Io),
    }
}
impl Drop for OwnedTerminal {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

struct SessionStore {
    sessions: BTreeMap<TerminalSessionUuid, OwnedTerminal>,
    maximum_sessions: usize,
    retained_bytes: usize,
    idle_timeout: Duration,
    completed_retention: Duration,
}

impl SessionStore {
    fn maintain(&mut self, now: Instant) -> Result<(), Error> {
        let mut failure = None;
        for terminal in self.sessions.values_mut() {
            let result = terminal.poll().and_then(|exit| {
                if exit.is_none()
                    && now.saturating_duration_since(terminal.last_activity) >= self.idle_timeout
                {
                    terminal.request_stop()?;
                }
                Ok(())
            });
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        self.sessions.retain(|_, terminal| {
            !(terminal.removable()
                && terminal.completed_at.is_some_and(|completed| {
                    now.saturating_duration_since(completed) >= self.completed_retention
                }))
        });
        while self
            .sessions
            .values()
            .filter(|terminal| terminal.exit.is_some())
            .count()
            > MAX_COMPLETED
        {
            if !self.evict_completed() {
                break;
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn evict_completed(&mut self) -> bool {
        let oldest = self
            .sessions
            .iter()
            .filter(|(_, terminal)| terminal.removable())
            .min_by_key(|(_, terminal)| terminal.completed_at)
            .map(|(session, _)| *session);
        oldest.is_some_and(|session| self.sessions.remove(&session).is_some())
    }

    fn reserve(&mut self) -> Result<(), Error> {
        self.maintain(Instant::now())?;
        let active = self
            .sessions
            .values()
            .filter(|terminal| terminal.exit.is_none())
            .count();
        if active >= self.maximum_sessions {
            return Err(Error::ResourceExhausted);
        }
        if self.sessions.len() >= MAX_RESOURCES && !self.evict_completed() {
            return Err(Error::ResourceExhausted);
        }
        Ok(())
    }

    fn terminal_mut(&mut self, session: TerminalSessionUuid) -> Result<&mut OwnedTerminal, Error> {
        self.sessions
            .get_mut(&session)
            .ok_or(Error::SessionNotFound)
    }

    fn prepare_input(
        &mut self,
        session: TerminalSessionUuid,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<Option<Box<dyn Write + Send>>, Error> {
        if bytes.is_empty() || bytes.len() > 256 * 1024 {
            return Err(Error::InvalidArgument);
        }
        let terminal = self.terminal_mut(session)?;
        if terminal.input_unknown {
            return Err(Error::OutcomeIndeterminate);
        }
        if sequence == terminal.sequence && terminal.last_input.as_deref() == Some(bytes) {
            return Ok(None);
        }
        if terminal.poll()?.is_some() || terminal.terminated {
            return Err(Error::SessionNotFound);
        }
        if terminal.sequence.checked_add(1) != Some(sequence) {
            return Err(Error::OperationConflict);
        }
        let writer = terminal.writer.take().ok_or(Error::SessionNotFound)?;
        terminal.input_unknown = true;
        terminal.last_activity = Instant::now();
        Ok(Some(writer))
    }

    fn finish_input(
        &mut self,
        session: TerminalSessionUuid,
        sequence: u64,
        bytes: &[u8],
        writer: Box<dyn Write + Send>,
        result: std::io::Result<()>,
    ) -> Result<(), Error> {
        let terminal = self
            .sessions
            .get_mut(&session)
            .ok_or(Error::OutcomeIndeterminate)?;
        if terminal.exit.is_none() && !terminal.terminated {
            terminal.writer = Some(writer);
        }
        result.map_err(|_| Error::OutcomeIndeterminate)?;
        terminal.sequence = sequence;
        terminal.last_input = Some(bytes.to_vec());
        terminal.input_unknown = false;
        Ok(())
    }
}

fn supervise(store: &Weak<Mutex<SessionStore>>, stopping: &AtomicBool) {
    let mut previous_failure = None;
    while !stopping.load(Ordering::Acquire) {
        let Some(store) = store.upgrade() else {
            return;
        };
        if let Ok(mut store) = store.try_lock() {
            let failure = store.maintain(Instant::now()).err();
            if failure.is_some() && failure != previous_failure {
                eprintln!("terminal lifecycle maintenance failed: {failure:?}");
            }
            previous_failure = failure;
        }
        drop(store);
        thread::park_timeout(SUPERVISION_INTERVAL);
    }
}

/// Native terminal host with a local supervisor independent of the control connection.
pub struct PortableTerminals {
    store: Arc<Mutex<SessionStore>>,
    stopping: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
}

impl PortableTerminals {
    /// Create a host with positive bounded session/output limits.
    ///
    /// # Errors
    /// Returns a typed failure for invalid limits or an unavailable supervisor.
    pub fn new(maximum_sessions: usize, retained_bytes: usize) -> Result<Self, Error> {
        Self::with_timeouts(
            maximum_sessions,
            retained_bytes,
            ACTIVE_IDLE,
            COMPLETED_RETENTION,
        )
    }

    fn with_timeouts(
        maximum_sessions: usize,
        retained_bytes: usize,
        idle_timeout: Duration,
        completed_retention: Duration,
    ) -> Result<Self, Error> {
        if maximum_sessions == 0
            || maximum_sessions > 10
            || retained_bytes == 0
            || retained_bytes > 4 * 1024 * 1024
        {
            return Err(Error::InvalidArgument);
        }
        let store = Arc::new(Mutex::new(SessionStore {
            sessions: BTreeMap::new(),
            maximum_sessions,
            retained_bytes,
            idle_timeout,
            completed_retention,
        }));
        let stopping = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&store);
        let stop = Arc::clone(&stopping);
        let supervisor = thread::Builder::new()
            .name("rdc-terminal-supervisor".into())
            .spawn(move || supervise(&weak, &stop))
            .map_err(|_| Error::Io)?;
        Ok(Self {
            store,
            stopping,
            supervisor: Some(supervisor),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, SessionStore>, Error> {
        self.store.lock().map_err(|_| Error::Io)
    }

    /// Read retained output using an independent absolute byte cursor.
    /// # Errors
    /// Rejects missing resources, gaps and invalid bounds.
    pub fn read(
        &mut self,
        session: TerminalSessionUuid,
        cursor: u64,
        maximum: usize,
    ) -> Result<Vec<u8>, Error> {
        Ok(self.lock()?.read(session, cursor, maximum)?.data)
    }

    /// Observe the reaped child exit code while preserving retained output.
    /// # Errors
    /// Rejects missing resources and OS failures.
    pub fn exit_code(&mut self, session: TerminalSessionUuid) -> Result<Option<u32>, Error> {
        self.lock()?.terminal_mut(session)?.poll()
    }

    /// Send sequenced input without holding the store lock during blocking OS writes.
    /// # Errors
    /// Rejects invalid sequences, unavailable sessions and uncertain writes.
    pub fn write(
        &mut self,
        session: TerminalSessionUuid,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let Some(mut writer) = self.lock()?.prepare_input(session, sequence, bytes)? else {
            return Ok(());
        };
        let result = writer.write_all(bytes).and_then(|()| writer.flush());
        self.lock()?
            .finish_input(session, sequence, bytes, writer, result)
    }

    /// Resize an explicit owned terminal console.
    /// # Errors
    /// Rejects missing sessions, invalid dimensions and OS failures.
    pub fn resize(
        &self,
        session: TerminalSessionUuid,
        columns: u16,
        rows: u16,
    ) -> Result<(), Error> {
        self.lock()?.resize(session, columns, rows)
    }

    /// Terminate and reap an explicit managed child.
    /// # Errors
    /// Rejects missing sessions and unsuccessful or overdue OS termination.
    pub fn terminate(&mut self, session: TerminalSessionUuid) -> Result<(), Error> {
        self.lock()?.terminal_mut(session)?.close()
    }
}

impl Drop for PortableTerminals {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.thread().unpark();
            let _ = supervisor.join();
        }
    }
}

fn command(request: &StartTerminal) -> Result<CommandBuilder, Error> {
    if request.command.is_empty()
        || request.command.len() > 16384
        || request.command.contains('\0')
        || request.shell.contains('\0')
    {
        return Err(Error::InvalidArgument);
    }
    let mut command = CommandBuilder::new(&request.shell);
    if cfg!(windows) && ["cmd", "cmd.exe"].contains(&request.shell.as_str()) {
        command.args(["/D", "/S", "/C", request.command.as_str()]);
    } else if cfg!(windows) {
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-Command",
            request.command.as_str(),
        ]);
    } else {
        command.args(["-c", request.command.as_str()]);
    }
    command.cwd(&request.working_directory);
    Ok(command)
}

fn collect(mut reader: Box<dyn Read + Send>, output: &Arc<Mutex<Output>>) {
    let mut bytes = [0; 8192];
    loop {
        match reader.read(&mut bytes) {
            Ok(0) | Err(_) => break, // Linux PTYs can report EIO at ordinary slave closure.
            Ok(size) => {
                if let Ok(mut output) = output.lock() {
                    output.append(&bytes[..size]);
                } else {
                    break;
                }
            }
        }
    }
}

impl SessionStore {
    fn start(&mut self, request: &StartTerminal) -> Result<TerminalSessionUuid, Error> {
        self.reserve()?;
        #[cfg(unix)]
        let spawn_guard = PTY_SPAWN_LOCK.lock().map_err(|_| Error::Io)?;
        let command = command(request)?;
        let pair = native_pty_system()
            .openpty(PtySize::default())
            .map_err(|_| Error::Io)?;
        let reader = pair.master.try_clone_reader().map_err(|_| Error::Io)?;
        let writer = pair.master.take_writer().map_err(|_| Error::Io)?;
        let child = pair.slave.spawn_command(command).map_err(|_| Error::Io)?;
        #[cfg(unix)]
        drop(spawn_guard);
        let os_pid = child.process_id().ok_or(Error::Io)?;
        drop(pair.slave);
        let output = Arc::new(Mutex::new(Output {
            bytes: VecDeque::new(),
            end: 0,
            maximum: self.retained_bytes,
            failed: false,
        }));
        let mut terminal = OwnedTerminal {
            child,
            os_pid,
            master: Some(pair.master),
            writer: Some(writer),
            output: Arc::clone(&output),
            reader: None,
            exit: None,
            sequence: 0,
            last_input: None,
            input_unknown: false,
            terminated: false,
            last_activity: Instant::now(),
            completed_at: None,
        };
        if cfg!(windows) {
            terminal
                .writer
                .as_mut()
                .ok_or(Error::Io)?
                .write_all(b"\x1b[1;1R")
                .map_err(|_| Error::Io)?;
        }
        terminal.reader = Some(
            std::thread::Builder::new()
                .name("rdc-pty-output".into())
                .spawn(move || collect(reader, &output))
                .map_err(|_| Error::Io)?,
        );
        let session = TerminalSessionUuid::new(*uuid::Uuid::new_v4().as_bytes())?;
        self.sessions.insert(session, terminal);
        Ok(session)
    }
    fn configure_limit(&mut self, maximum: usize) -> Result<(), Error> {
        if maximum > 10 {
            return Err(Error::InvalidArgument);
        }
        self.maximum_sessions = maximum;
        Ok(())
    }
    fn snapshot(&mut self, session: TerminalSessionUuid) -> Result<TerminalSnapshot, Error> {
        let terminal = self
            .sessions
            .get_mut(&session)
            .ok_or(Error::SessionNotFound)?;
        let exit = terminal.poll()?;
        let output = terminal.output.lock().map_err(|_| Error::Io)?;
        let state = if terminal.terminated && exit.is_some() {
            TerminalState::Terminated
        } else if exit.is_some() {
            TerminalState::Exited
        } else {
            TerminalState::Running
        };
        Ok(TerminalSnapshot {
            terminal_session_uuid: session,
            os_pid: terminal.os_pid,
            state,
            retained_base: output.end - output.bytes.len() as u64,
            output_end: output.end,
            exit_code: exit.map(i32::try_from).transpose().map_err(|_| Error::Io)?,
            input_sequence: terminal.sequence,
            output_complete: exit.is_some() && terminal.reader.is_none(),
        })
    }
    fn list(&mut self) -> Result<Vec<TerminalSnapshot>, Error> {
        self.sessions
            .keys()
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
            .map(|session| self.snapshot(session))
            .collect()
    }
    fn read(
        &mut self,
        session: TerminalSessionUuid,
        cursor: u64,
        maximum: usize,
    ) -> Result<TerminalOutput, Error> {
        if maximum == 0 || maximum > 256 * 1024 {
            return Err(Error::InvalidArgument);
        }
        let terminal = self.terminal_mut(session)?;
        let output = terminal.output.lock().map_err(|_| Error::Io)?;
        let data = output.read(cursor, maximum)?;
        terminal.last_activity = Instant::now();
        Ok(TerminalOutput {
            terminal_session_uuid: session,
            offset: cursor,
            data,
            retained_base: output.end - output.bytes.len() as u64,
            output_end: output.end,
        })
    }
    fn resize(
        &mut self,
        session: TerminalSessionUuid,
        columns: u16,
        rows: u16,
    ) -> Result<(), Error> {
        if columns == 0 || rows == 0 {
            return Err(Error::InvalidArgument);
        }
        let terminal = self.terminal_mut(session)?;
        terminal
            .master
            .as_ref()
            .ok_or(Error::SessionNotFound)?
            .resize(PtySize {
                cols: columns,
                rows,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|_| Error::Io)?;
        terminal.last_activity = Instant::now();
        Ok(())
    }
}

impl TerminalPort for PortableTerminals {
    fn start(&mut self, request: &StartTerminal) -> Result<TerminalSessionUuid, Error> {
        self.lock()?.start(request)
    }
    fn configure_limit(&mut self, maximum: usize) -> Result<(), Error> {
        self.lock()?.configure_limit(maximum)
    }
    fn snapshot(&mut self, session: TerminalSessionUuid) -> Result<TerminalSnapshot, Error> {
        self.lock()?.snapshot(session)
    }
    fn list(&mut self) -> Result<Vec<TerminalSnapshot>, Error> {
        self.lock()?.list()
    }
    fn read(
        &mut self,
        session: TerminalSessionUuid,
        cursor: u64,
        maximum: usize,
    ) -> Result<TerminalOutput, Error> {
        self.lock()?.read(session, cursor, maximum)
    }
    fn write(
        &mut self,
        session: TerminalSessionUuid,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        PortableTerminals::write(self, session, sequence, bytes)
    }
    fn resize(
        &mut self,
        session: TerminalSessionUuid,
        columns: u16,
        rows: u16,
    ) -> Result<(), Error> {
        PortableTerminals::resize(self, session, columns, rows)
    }
    fn terminate(&mut self, session: TerminalSessionUuid) -> Result<(), Error> {
        PortableTerminals::terminate(self, session)
    }
}

#[cfg(test)]
mod tests;
