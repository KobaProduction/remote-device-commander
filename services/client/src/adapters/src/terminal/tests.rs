//! Native supervision regressions; real processes are short and owned by the fixture.
use super::*;

#[cfg(target_os = "linux")]
fn request(root: &std::path::Path, command: &str) -> StartTerminal {
    StartTerminal {
        command: command.into(),
        shell: "/bin/sh".into(),
        working_directory: root.to_string_lossy().into_owned(),
    }
}

#[cfg(target_os = "linux")]
fn wait_reaped(pid: u32) {
    let path = format!("/proc/{pid}/stat");
    let deadline = Instant::now() + Duration::from_secs(8);
    while std::path::Path::new(&path).exists() {
        assert!(Instant::now() < deadline, "owned child was not reaped");
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn supervisor_reaps_without_a_read_list_or_connection_tick() -> Result<(), Error> {
    let root = tempfile::tempdir().map_err(|_| Error::Io)?;
    let mut terminals = PortableTerminals::new(1, 65536)?;
    let sid = terminals.start(&request(root.path(), "sleep 0.5; exit 7"))?;
    let initial = terminals.snapshot(sid)?;
    assert_eq!(initial.state, TerminalState::Running);
    wait_reaped(initial.os_pid);
    let completed = terminals.snapshot(sid)?;
    assert_eq!(completed.state, TerminalState::Exited);
    assert_eq!(completed.exit_code, Some(7));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn unattended_terminal_expires_and_completed_record_is_removed() -> Result<(), Error> {
    let root = tempfile::tempdir().map_err(|_| Error::Io)?;
    let mut terminals = PortableTerminals::with_timeouts(
        1,
        65536,
        Duration::from_millis(400),
        Duration::from_secs(2),
    )?;
    let sid = terminals.start(&request(root.path(), "exec sleep 30"))?;
    let initial = terminals.snapshot(sid)?;
    assert_eq!(initial.state, TerminalState::Running);
    wait_reaped(initial.os_pid);
    assert_eq!(terminals.snapshot(sid)?.state, TerminalState::Terminated);
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match terminals.snapshot(sid) {
            Err(Error::SessionNotFound) => break,
            Ok(_) => (),
            Err(error) => return Err(error),
        }
        assert!(
            Instant::now() < deadline,
            "completed history did not expire"
        );
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn successful_reads_renew_an_active_lease_but_listing_does_not() -> Result<(), Error> {
    let root = tempfile::tempdir().map_err(|_| Error::Io)?;
    let mut terminals = PortableTerminals::with_timeouts(
        1,
        65536,
        Duration::from_millis(700),
        Duration::from_secs(5),
    )?;
    let sid = terminals.start(&request(root.path(), "exec sleep 30"))?;
    let pid = terminals.snapshot(sid)?.os_pid;
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(200));
        terminals.read(sid, 0, 256)?;
        assert_eq!(terminals.snapshot(sid)?.state, TerminalState::Running);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while terminals.snapshot(sid)?.state == TerminalState::Running {
        assert!(
            Instant::now() < deadline,
            "snapshot unexpectedly renewed the lease"
        );
        thread::sleep(Duration::from_millis(50));
    }
    wait_reaped(pid);
    Ok(())
}
