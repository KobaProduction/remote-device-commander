//! Local console presentation only. Never feed command contents into telemetry.
use remote_device_commander_adapters::wire;
use std::io::{self, IsTerminal as _, Write as _};

const DETAIL_LIMIT: usize = 4096;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    received: u64,
    handled: u64,
    queued: u64,
    sent: Option<u64>,
    failed: u64,
    server: Option<u64>,
}

impl Counts {
    fn observe(&mut self, count: Option<u64>) {
        if let Some(count) = count
            && count <= self.queued
            && self.server.is_none_or(|previous| count >= previous)
        {
            self.server = Some(count);
        }
    }

    fn summary(self) -> String {
        let server = self
            .server
            .map_or_else(|| "unknown".to_owned(), |value| value.to_string());
        let sent = self
            .sent
            .map_or_else(|| "unknown".to_owned(), |value| value.to_string());
        format!(
            "calls={}  handled={}  queued={}  sent={}  server={}  failed={}",
            self.received, self.handled, self.queued, sent, server, self.failed
        )
    }
}

fn color_enabled() -> bool {
    io::stderr().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var_os("TERM").is_none_or(|term| term != "dumb")
        && (!cfg!(windows)
            || std::env::var_os("WT_SESSION").is_some()
            || std::env::var_os("TERM").is_some())
}

pub(super) fn status(label: &str, message: &str, tone: &str) {
    if color_enabled() {
        eprintln!("\x1b[{tone}m[{label}]\x1b[0m {message}");
    } else {
        eprintln!("[{label}] {message}");
    }
}

// Untrusted terminal text must never inject ANSI/OSC, carriage returns or
// other control sequences into the client's own console. Bound diagnostics.
fn safe_text(text: &str) -> String {
    let mut end = text.len().min(DETAIL_LIMIT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut result = String::new();
    for ch in text[..end].chars() {
        if ch.is_control() && ch != '\n' && ch != '\t' {
            result.extend(ch.escape_default());
        } else {
            result.push(ch);
        }
    }
    if end < text.len() {
        result.push_str("\n[output truncated]");
    }
    result
}

fn describe_command(envelope: &wire::Envelope) -> String {
    use wire::command::Action;
    let Some(wire::envelope::Payload::Command(command)) = &envelope.payload else {
        return "invalid command".to_owned();
    };
    match command.action.as_ref() {
        Some(Action::StartTerminal(request)) => {
            format!("start_terminal\n{}", safe_text(&request.command))
        }
        Some(Action::WriteTerminal(_)) => "write_terminal (input hidden)".to_owned(),
        Some(Action::ReadTerminal(_)) => "read_terminal".to_owned(),
        Some(Action::ListTerminals(_)) => "list_terminals".to_owned(),
        Some(Action::ResizeTerminal(_)) => "resize_terminal".to_owned(),
        Some(Action::TerminateTerminal(_)) => "terminate_terminal".to_owned(),
        Some(Action::BeginDownload(_)) => "begin_download".to_owned(),
        Some(Action::BeginUpload(_)) => "begin_upload".to_owned(),
        Some(Action::CompleteUpload(_)) => "complete_upload".to_owned(),
        Some(Action::GetTransfer(_)) => "get_transfer".to_owned(),
        Some(Action::CancelTransfer(_)) => "cancel_transfer".to_owned(),
        Some(Action::OpenProxy(_)) => "open_proxy".to_owned(),
        Some(Action::CloseProxy(_)) => "close_proxy".to_owned(),
        Some(Action::ListProxies(_)) => "list_proxies".to_owned(),
        _ => "other control command (payload hidden)".to_owned(),
    }
}

fn describe_result(result: &wire::CommandResult) -> String {
    use wire::command_result::Result as R;
    let state =
        wire::OperationState::try_from(result.state).map_or("unknown", |value| value.as_str_name());
    match result.result.as_ref() {
        Some(R::TerminalOutput(output)) => {
            format!(
                "{state}\n{}",
                safe_text(&String::from_utf8_lossy(&output.data))
            )
        }
        Some(R::Terminal(terminal)) => {
            let process = wire::TerminalState::try_from(terminal.state)
                .map_or("unknown", |value| value.as_str_name());
            format!(
                "{state}  {process}  pid={}  exit={:?}",
                terminal.os_pid, terminal.exit_code
            )
        }
        Some(R::Failure(failure)) => {
            let code = wire::ErrorCode::try_from(failure.code)
                .map_or("unknown", |value| value.as_str_name());
            format!("{state}  {code}")
        }
        Some(R::Terminals(terminals)) => format!("{state}  sessions={}", terminals.sessions.len()),
        Some(R::Transfer(transfer)) => format!(
            "{state}  size={}  acknowledged={}",
            transfer.declared_size, transfer.acknowledged_offset
        ),
        _ => state.to_owned(),
    }
}

/// A route-scoped presentation, reset on reconnection. No retained command history.
pub(super) struct Console {
    counts: Counts,
    last: Option<Counts>,
    verbose: bool,
    interactive: bool,
    color: bool,
}

impl Console {
    pub(super) fn new(verbose: bool) -> Self {
        Self {
            counts: Counts::default(),
            last: None,
            verbose,
            interactive: io::stderr().is_terminal(),
            color: color_enabled(),
        }
    }

    pub(super) fn received(&mut self, message: &wire::Envelope) {
        self.counts.received = self.counts.received.saturating_add(1);
        if self.verbose {
            status(
                "command",
                &format!("#{}  {}\n", self.counts.received, describe_command(message)),
                "36",
            );
        }
    }

    pub(super) fn handled(&mut self, reply: &wire::Envelope) {
        self.counts.handled = self.counts.handled.saturating_add(1);
        if let Some(wire::envelope::Payload::CommandResult(result)) = &reply.payload {
            let success = result.state == i32::from(wire::OperationState::Completed);
            if !success {
                self.counts.failed = self.counts.failed.saturating_add(1);
            }
            if self.verbose {
                status(
                    "result",
                    &format!("{}\n", describe_result(result)),
                    if success { "32" } else { "31" },
                );
            }
        }
    }

    pub(super) fn transmitted(&mut self, sent: Option<u64>) {
        self.counts.sent = sent;
    }

    pub(super) fn queued(&mut self, sent: Option<u64>) {
        self.counts.queued = self.counts.queued.saturating_add(1);
        self.transmitted(sent);
        if self.interactive || self.verbose {
            self.show();
        }
    }

    pub(super) fn heartbeat(&mut self, heartbeat: &wire::Heartbeat) {
        self.counts.observe(heartbeat.processed_results);
        self.show();
    }

    pub(super) fn show(&mut self) {
        if self.last == Some(self.counts) {
            return;
        }
        self.last = Some(self.counts);
        let text = self.counts.summary();
        if self.color && !self.verbose {
            // Repaint one row; no cursor-control sequences on redirected streams.
            let mut out = io::stderr().lock();
            let _ = write!(out, "\r\x1b[2K\x1b[32m[activity]\x1b[0m {text}");
            let _ = out.flush();
        } else {
            status("activity", &text, "32");
        }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.show();
        if self.color && !self.verbose {
            eprintln!();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_receipts_are_optional_bounded_and_monotonic() {
        let mut counts = Counts {
            received: 3,
            handled: 3,
            queued: 2,
            ..Counts::default()
        };
        counts.observe(None);
        assert!(counts.summary().contains("server=unknown"));
        counts.observe(Some(1));
        counts.observe(Some(0));
        counts.observe(Some(3));
        assert_eq!(counts.server, Some(1));
        counts.observe(Some(2));
        assert!(
            counts
                .summary()
                .contains("calls=3  handled=3  queued=2  sent=unknown  server=2")
        );
    }

    #[test]
    fn diagnostic_output_does_not_execute_terminal_escape_sequences() {
        let text = safe_text("hello\x1b]52;clipboard\x07\r\nПривет");
        assert!(!text.contains('\x1b') && !text.contains('\x07') && !text.contains('\r'));
        assert!(text.contains("Привет"));
        assert!(safe_text(&"я".repeat(3000)).ends_with("[output truncated]"));
    }
}
