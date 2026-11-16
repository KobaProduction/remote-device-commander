//! Native PTY adapter; all process operations select owned terminal UUIDs.

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rdc_client_application::terminal::{TerminalOutput, TerminalSnapshot, TerminalState};
use rdc_client_application::{StartTerminal, TerminalPort};
use rdc_client_domain::{Error, TerminalSessionUuid};
use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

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
}
impl OwnedTerminal {
    fn poll(&mut self) -> Result<Option<u32>, Error> {
        if self.exit.is_none() {
            self.exit = self
                .child
                .try_wait()
                .map_err(|_| Error::Io)?
                .map(|status| status.exit_code());
        }
        Ok(self.exit)
    }
    fn close(&mut self) -> Result<(), Error> {
        if self.poll()?.is_none() {
            self.terminated = true;
        }
        self.writer.take();
        // Closing the PTY revokes the owned console; never select an ambient PID.
        self.master.take();
        if self.poll()?.is_none() {
            self.child.kill().map_err(|_| Error::Io)?;
            self.exit = Some(self.child.wait().map_err(|_| Error::Io)?.exit_code());
        }
        if let Some(reader) = self.reader.take() {
            reader.join().map_err(|_| Error::Io)?;
        }
        Ok(())
    }
}
impl Drop for OwnedTerminal {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Native terminal host with explicit bounded session/output ownership.
pub struct PortableTerminals {
    sessions: BTreeMap<TerminalSessionUuid, OwnedTerminal>,
    maximum_sessions: usize,
    retained_bytes: usize,
}
impl PortableTerminals {
    /// Create a host with positive bounded session/output limits.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn new(maximum_sessions: usize, retained_bytes: usize) -> Result<Self, Error> {
        if maximum_sessions == 0
            || maximum_sessions > 4
            || retained_bytes == 0
            || retained_bytes > 4 * 1024 * 1024
        {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            sessions: BTreeMap::new(),
            maximum_sessions,
            retained_bytes,
        })
    }
    /// Read retained output from an explicit independent byte cursor.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn read(
        &mut self,
        session: TerminalSessionUuid,
        cursor: u64,
        maximum: usize,
    ) -> Result<Vec<u8>, Error> {
        if maximum == 0 || maximum > 256 * 1024 {
            return Err(Error::InvalidArgument);
        }
        self.sessions
            .get(&session)
            .ok_or(Error::SessionNotFound)?
            .output
            .lock()
            .map_err(|_| Error::Io)?
            .read(cursor, maximum)
    }
    /// Poll and reap a naturally exited child, preserving its retained output.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn exit_code(&mut self, session: TerminalSessionUuid) -> Result<Option<u32>, Error> {
        self.sessions
            .get_mut(&session)
            .ok_or(Error::SessionNotFound)?
            .poll()
    }
    /// Ordered input for one explicit session; uncertain writes cannot replay.
    /// # Errors
    /// Rejects missing sessions, conflicting sequences, bounds and uncertain OS writes.
    pub fn write(
        &mut self,
        session: TerminalSessionUuid,
        sequence: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        if bytes.len() > 256 * 1024 {
            return Err(Error::InvalidArgument);
        }
        let terminal = self
            .sessions
            .get_mut(&session)
            .ok_or(Error::SessionNotFound)?;
        if terminal.input_unknown {
            return Err(Error::OutcomeIndeterminate);
        }
        if sequence == terminal.sequence && terminal.last_input.as_deref() == Some(bytes) {
            return Ok(());
        }
        if terminal.sequence.checked_add(1) != Some(sequence) {
            return Err(Error::OperationConflict);
        }
        terminal.input_unknown = true;
        let writer = terminal.writer.as_mut().ok_or(Error::SessionNotFound)?;
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(|_| Error::OutcomeIndeterminate)?;
        terminal.sequence = sequence;
        terminal.last_input = Some(bytes.to_vec());
        terminal.input_unknown = false;
        Ok(())
    }
    /// Resize the native pseudo console without selecting a process by PID.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn resize(
        &self,
        session: TerminalSessionUuid,
        columns: u16,
        rows: u16,
    ) -> Result<(), Error> {
        if columns == 0 || rows == 0 {
            return Err(Error::InvalidArgument);
        }
        self.sessions
            .get(&session)
            .ok_or(Error::SessionNotFound)?
            .master
            .as_ref()
            .ok_or(Error::SessionNotFound)?
            .resize(PtySize {
                cols: columns,
                rows,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|_| Error::Io)
    }
    /// Terminate and reap only the selected owned console.
    ///
    /// # Errors
    /// Returns a typed failure for invalid input, denied policy or an unsuccessful adapter operation.
    pub fn terminate(&mut self, session: TerminalSessionUuid) -> Result<(), Error> {
        self.sessions
            .get_mut(&session)
            .ok_or(Error::SessionNotFound)?
            .close()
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

impl TerminalPort for PortableTerminals {
    fn start(&mut self, request: &StartTerminal) -> Result<TerminalSessionUuid, Error> {
        if self.sessions.len() >= self.maximum_sessions {
            return Err(Error::ResourceExhausted);
        }
        let command = command(request)?;
        let pair = native_pty_system()
            .openpty(PtySize::default())
            .map_err(|_| Error::Io)?;
        let reader = pair.master.try_clone_reader().map_err(|_| Error::Io)?;
        let writer = pair.master.take_writer().map_err(|_| Error::Io)?;
        let child = pair.slave.spawn_command(command).map_err(|_| Error::Io)?;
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
        if maximum > 4 {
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
        let state = if terminal.terminated {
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
        })
    }
    fn list(&mut self) -> Result<Vec<TerminalSnapshot>, Error> {
        self.sessions
            .keys()
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
            .map(|session| TerminalPort::snapshot(self, session))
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
        let output = self
            .sessions
            .get(&session)
            .ok_or(Error::SessionNotFound)?
            .output
            .lock()
            .map_err(|_| Error::Io)?;
        Ok(TerminalOutput {
            terminal_session_uuid: session,
            offset: cursor,
            data: output.read(cursor, maximum)?,
            retained_base: output.end - output.bytes.len() as u64,
            output_end: output.end,
        })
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
