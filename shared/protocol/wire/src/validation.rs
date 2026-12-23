//! Structural validation of transport DTOs, independent of authentication policy.

use prost::Message;

use crate::{DecodeLimits, PROTOCOL_MAJOR, WireViolation, v1};

pub(crate) fn envelope(frame: &v1::Envelope, limits: DecodeLimits) -> Result<(), WireViolation> {
    if frame.encoded_len() > limits.max_envelope_bytes {
        return Err(WireViolation::FrameTooLarge);
    }
    if frame
        .version
        .as_ref()
        .is_none_or(|v| v.major != PROTOCOL_MAJOR)
    {
        return Err(WireViolation::UnsupportedVersion);
    }
    uuid(frame.message_uuid.as_ref())?;
    let payload = frame
        .payload
        .as_ref()
        .ok_or(WireViolation::MissingPayload)?;
    if let v1::envelope::Payload::ClientHello(hello) = payload {
        return client_hello(frame, hello);
    }
    if let Some(operation) = frame.operation_uuid.as_ref() {
        uuid(Some(operation))?;
    }
    fence(frame.fence.as_ref())?;
    trace(frame.trace_context.as_ref())?;
    payload_value(frame, payload, limits)
}

fn uuid(value: Option<&v1::Uuid>) -> Result<(), WireViolation> {
    match value {
        Some(id) if id.value.len() == 16 && id.value.iter().any(|byte| *byte != 0) => Ok(()),
        _ => Err(WireViolation::InvalidUuid),
    }
}

fn fence(value: Option<&v1::RouteFence>) -> Result<(), WireViolation> {
    let value = value.ok_or(WireViolation::InvalidFence)?;
    let identities = [
        &value.device_uuid,
        &value.boot_uuid,
        &value.connection_uuid,
        &value.server_epoch_uuid,
    ];
    if value.generation == 0 || identities.into_iter().any(|id| uuid(id.as_ref()).is_err()) {
        return Err(WireViolation::InvalidFence);
    }
    Ok(())
}

fn client_hello(frame: &v1::Envelope, hello: &v1::ClientHello) -> Result<(), WireViolation> {
    if frame.fence.is_some() || frame.operation_uuid.is_some() {
        return Err(WireViolation::InvalidFence);
    }
    uuid(hello.device_uuid.as_ref())?;
    uuid(hello.boot_uuid.as_ref())?;
    trace(frame.trace_context.as_ref())?;
    if hello.capabilities.is_none()
        || hello.client_version.is_empty()
        || hello.client_version.len() > 128
    {
        return Err(WireViolation::InvalidValue);
    }
    offered_limits(hello.limits.as_ref(), hello.capabilities.as_ref())
}

fn offered_limits(
    value: Option<&v1::Limits>,
    capabilities: Option<&v1::Capabilities>,
) -> Result<(), WireViolation> {
    let value = value.ok_or(WireViolation::InvalidValue)?;
    let capabilities = capabilities.ok_or(WireViolation::InvalidValue)?;
    let envelope =
        usize::try_from(value.max_envelope_bytes).map_err(|_| WireViolation::InvalidValue)?;
    let chunk = usize::try_from(value.max_chunk_bytes).map_err(|_| WireViolation::InvalidValue)?;
    DecodeLimits::new(envelope, chunk)?;
    let counts = [
        (value.max_terminals, capabilities.terminal, 10),
        (value.max_transfers, capabilities.files, 4),
        (value.max_proxy_streams, capabilities.http_proxy, 4),
    ];
    if counts
        .into_iter()
        .any(|(count, enabled, maximum)| count > maximum || (enabled && count == 0))
        || value.retained_output_bytes > 4_194_304
        || (capabilities.terminal && value.retained_output_bytes == 0)
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn trace(context: Option<&v1::TraceContext>) -> Result<(), WireViolation> {
    if context.is_some_and(|value| value.traceparent.len() > 512 || value.tracestate.len() > 512) {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn payload_value(
    frame: &v1::Envelope,
    value: &v1::envelope::Payload,
    limits: DecodeLimits,
) -> Result<(), WireViolation> {
    use v1::envelope::Payload;
    match value {
        Payload::ClientHello(_) => Err(WireViolation::InvalidFence),
        Payload::ServerWelcome(value) => {
            offered_limits(value.limits.as_ref(), value.capabilities.as_ref())
        }
        Payload::Heartbeat(_) => Ok(()),
        Payload::Command(value) => {
            uuid(frame.operation_uuid.as_ref())?;
            command(value, limits)
        }
        Payload::CommandAccepted(value) => {
            uuid(frame.operation_uuid.as_ref())?;
            accepted_state(value.state)
        }
        Payload::CommandResult(value) => {
            uuid(frame.operation_uuid.as_ref())?;
            command_result(value, limits)
        }
        Payload::TerminalEvent(value) => terminal_event(value, limits),
        Payload::TransferEvent(value) => transfer_event(value),
        Payload::ProxyEvent(value) => proxy_event(value, limits),
        Payload::ResumeRequest(value) => resume_request(value),
        Payload::ResumeResponse(value) => resume_response(value),
        Payload::Failure(value) => failure(value),
        Payload::DataChannelDemand(demand) => {
            if frame.operation_uuid.is_some() {
                return Err(WireViolation::InvalidValue);
            }
            data_channel_demand(demand, limits)
        }
        Payload::DataChannelState(state) => {
            if frame.operation_uuid.is_some() {
                return Err(WireViolation::InvalidValue);
            }
            uuid(state.data_channel_uuid.as_ref())?;
            if matches!(
                v1::DataChannelPhase::try_from(state.phase),
                Ok(v1::DataChannelPhase::Unspecified) | Err(_)
            ) {
                return Err(WireViolation::InvalidValue);
            }
            Ok(())
        }
        Payload::DataChannelClose(close) => {
            if frame.operation_uuid.is_some() {
                return Err(WireViolation::InvalidValue);
            }
            uuid(close.data_channel_uuid.as_ref())
        }
    }
}

fn data_channel_nonce(value: &[u8]) -> Result<(), WireViolation> {
    if value.len() != 32 || value.iter().all(|byte| *byte == 0) {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn data_limits(chunk_bytes: u32, streams: u32, limits: DecodeLimits) -> Result<(), WireViolation> {
    if chunk_bytes == 0
        || usize::try_from(chunk_bytes).map_err(|_| WireViolation::InvalidValue)?
            > limits.max_chunk_bytes
        || !(1..=4).contains(&streams)
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn data_channel_demand(
    demand: &v1::DataChannelDemand,
    limits: DecodeLimits,
) -> Result<(), WireViolation> {
    uuid(demand.data_channel_uuid.as_ref()).map_err(|_| WireViolation::InvalidValue)?;
    data_channel_nonce(&demand.nonce)?;
    if demand.expires_unix_ms == 0
        || [
            demand.file_progress_timeout_ms,
            demand.proxy_idle_timeout_ms,
            demand.http_stream_timeout_ms,
            demand.close_grace_timeout_ms,
        ]
        .iter()
        .any(|value| !(1..=3_600_000).contains(value))
        || demand.transfer_uuids.len() + demand.upload_uuids.len() + demand.proxy_streams.len()
            > demand.max_streams as usize
    {
        return Err(WireViolation::InvalidValue);
    }
    unique_ids(demand.transfer_uuids.iter().map(Some))?;
    unique_ids(demand.upload_uuids.iter().map(Some))?;
    if demand
        .upload_uuids
        .iter()
        .any(|id| demand.transfer_uuids.contains(id))
    {
        return Err(WireViolation::InvalidValue);
    }
    let mut proxy_owners = std::collections::HashSet::new();
    for stream in &demand.proxy_streams {
        uuid(stream.proxy_session_uuid.as_ref())?;
        uuid(stream.stream_uuid.as_ref())?;
        if !proxy_owners.insert((
            stream.proxy_session_uuid.as_ref(),
            stream.stream_uuid.as_ref(),
        )) {
            return Err(WireViolation::InvalidUuid);
        }
    }
    data_limits(demand.max_chunk_bytes, demand.max_streams, limits)
}

fn data_stream_ref(value: Option<&v1::DataStreamRef>) -> Result<(), WireViolation> {
    use v1::data_stream_ref::Owner;
    let value = value.ok_or(WireViolation::InvalidUuid)?;
    match value.owner.as_ref().ok_or(WireViolation::InvalidUuid)? {
        Owner::TransferUuid(value) => uuid(Some(value)),
        Owner::Proxy(value) => {
            uuid(value.proxy_session_uuid.as_ref())?;
            uuid(value.stream_uuid.as_ref())
        }
    }
}

pub(crate) fn data_envelope(
    frame: &v1::DataEnvelope,
    limits: DecodeLimits,
) -> Result<(), WireViolation> {
    if frame.encoded_len() > limits.max_envelope_bytes {
        return Err(WireViolation::FrameTooLarge);
    }
    if frame
        .version
        .as_ref()
        .is_none_or(|version| version.major != PROTOCOL_MAJOR)
    {
        return Err(WireViolation::UnsupportedVersion);
    }
    uuid(frame.data_channel_uuid.as_ref())?;
    uuid(frame.message_uuid.as_ref())?;
    fence(frame.control_fence.as_ref())?;
    let payload = frame
        .payload
        .as_ref()
        .ok_or(WireViolation::MissingPayload)?;
    data_payload(payload, limits)
}

fn data_payload(
    payload: &v1::data_envelope::Payload,
    limits: DecodeLimits,
) -> Result<(), WireViolation> {
    use v1::data_envelope::Payload;
    match payload {
        Payload::Hello(value) => data_channel_nonce(&value.nonce),
        Payload::Welcome(value) => data_limits(value.max_chunk_bytes, value.max_streams, limits),
        Payload::FileChunk(value) => {
            uuid(value.transfer_uuid.as_ref())?;
            chunk(value.offset, &value.data, limits)
        }
        Payload::FileAck(value) => uuid(value.transfer_uuid.as_ref()),
        Payload::HttpRequest(value) => proxy_request(value, limits),
        Payload::HttpRequestBody(value) => {
            uuid(value.proxy_session_uuid.as_ref())?;
            uuid(value.stream_uuid.as_ref())?;
            chunk(value.offset, &value.data, limits)
        }
        Payload::HttpResponse(value) => proxy_event(value, limits),
        Payload::Credit(value) => {
            data_stream_ref(value.stream.as_ref())?;
            read_size(value.bytes_available, limits)
        }
        Payload::End(value) => data_stream_ref(value.stream.as_ref()),
        Payload::Cancel(value) => {
            data_stream_ref(value.stream.as_ref())?;
            match v1::ErrorCode::try_from(value.reason) {
                Ok(v1::ErrorCode::Cancelled | v1::ErrorCode::DeadlineExceeded) => Ok(()),
                _ => Err(WireViolation::InvalidValue),
            }
        }
        Payload::Failure(value) => failure(value),
    }
}

fn command(value: &v1::Command, limits: DecodeLimits) -> Result<(), WireViolation> {
    use v1::command::Action;
    match value.action.as_ref().ok_or(WireViolation::MissingPayload)? {
        Action::StartTerminal(value) => nonempty(&value.command, 32_768),
        Action::ListTerminals(_) | Action::ListSearches(_) | Action::ListProxies(_) => Ok(()),
        Action::WriteTerminal(value) => {
            uuid(value.terminal_session_uuid.as_ref())?;
            chunk(0, &value.input, limits)
        }
        Action::ReadTerminal(value) => {
            uuid(value.terminal_session_uuid.as_ref())?;
            uuid(value.reader_uuid.as_ref())?;
            read_size(value.max_bytes, limits)
        }
        Action::ResizeTerminal(value) => {
            uuid(value.terminal_session_uuid.as_ref())?;
            positive(value.columns)?;
            positive(value.rows)
        }
        Action::TerminateTerminal(value) => uuid(value.terminal_session_uuid.as_ref()),
        Action::BeginUpload(value) => {
            path(&value.path)?;
            digest(&value.sha256)
        }
        Action::BeginDownload(value) => path(&value.path),
        Action::WriteTransferChunk(value) => {
            uuid(value.transfer_uuid.as_ref())?;
            chunk(value.offset, &value.data, limits)
        }
        Action::ReadTransferChunk(value) => {
            uuid(value.transfer_uuid.as_ref())?;
            read_size(value.max_bytes, limits)
        }
        Action::CompleteUpload(value) => uuid(value.transfer_uuid.as_ref()),
        Action::CancelTransfer(value) => uuid(value.transfer_uuid.as_ref()),
        Action::GetTransfer(value) => uuid(value.transfer_uuid.as_ref()),
        Action::ReadFile(value) => {
            path(&value.path)?;
            positive(value.max_lines)?;
            read_size(value.max_bytes, limits)
        }
        Action::WriteFile(value) => {
            path(&value.path)?;
            write_mode(value.mode)?;
            std::str::from_utf8(&value.utf8_content).map_err(|_| WireViolation::InvalidValue)?;
            chunk(0, &value.utf8_content, limits)
        }
        Action::CreateDirectory(value) => path(&value.path),
        Action::ListDirectory(value) => {
            path(&value.path)?;
            positive(value.depth)?;
            positive(value.limit)
        }
        Action::MoveFile(value) => {
            path(&value.source)?;
            path(&value.destination)
        }
        Action::GetFileInfo(value) => path(&value.path),
        Action::EditText(value) => {
            path(&value.path)?;
            nonempty(&value.old_text, limits.max_chunk_bytes)?;
            positive(value.expected_replacements)
        }
        Action::StartSearch(value) => {
            path(&value.path)?;
            nonempty(&value.pattern, 4096)?;
            search_kind(value.kind)
        }
        Action::ReadSearch(value) => {
            uuid(value.search_uuid.as_ref())?;
            positive(value.limit)
        }
        Action::StopSearch(value) => uuid(value.search_uuid.as_ref()),
        Action::OpenProxy(value) => proxy_target(value.address, value.port, &value.base_path),
        Action::RequestProxy(value) => proxy_request(value, limits),
        Action::WriteProxyBody(value) => {
            uuid(value.proxy_session_uuid.as_ref())?;
            uuid(value.stream_uuid.as_ref())?;
            chunk(value.offset, &value.data, limits)
        }
        Action::CloseProxy(value) => uuid(value.proxy_session_uuid.as_ref()),
        Action::CancelProxyStream(value) => {
            uuid(value.proxy_session_uuid.as_ref())?;
            uuid(value.stream_uuid.as_ref())
        }
    }
}

fn nonempty(value: &str, maximum: usize) -> Result<(), WireViolation> {
    if value.is_empty() || value.len() > maximum || value.contains('\0') {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn path(value: &str) -> Result<(), WireViolation> {
    nonempty(value, 4096)
}

fn positive(value: u32) -> Result<(), WireViolation> {
    if value == 0 {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn digest(value: &[u8]) -> Result<(), WireViolation> {
    if value.len() != 32 {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn chunk(offset: u64, value: &[u8], limits: DecodeLimits) -> Result<(), WireViolation> {
    let length = u64::try_from(value.len()).map_err(|_| WireViolation::InvalidChunk)?;
    if value.len() > limits.max_chunk_bytes || offset.checked_add(length).is_none() {
        return Err(WireViolation::InvalidChunk);
    }
    Ok(())
}

fn read_size(value: u32, limits: DecodeLimits) -> Result<(), WireViolation> {
    let size = usize::try_from(value).map_err(|_| WireViolation::InvalidValue)?;
    if size == 0 || size > limits.max_chunk_bytes {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn write_mode(value: i32) -> Result<(), WireViolation> {
    match v1::WriteMode::try_from(value) {
        Ok(v1::WriteMode::Rewrite | v1::WriteMode::Append) => Ok(()),
        _ => Err(WireViolation::InvalidValue),
    }
}

fn search_kind(value: i32) -> Result<(), WireViolation> {
    match v1::SearchKind::try_from(value) {
        Ok(v1::SearchKind::Files | v1::SearchKind::Content) => Ok(()),
        _ => Err(WireViolation::InvalidValue),
    }
}

fn origin_path(value: &str) -> Result<(), WireViolation> {
    nonempty(value, 4096)?;
    if !value.starts_with('/')
        || value.starts_with("//")
        || value.contains('\\')
        || value.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn proxy_target(address: i32, port: u32, base_path: &str) -> Result<(), WireViolation> {
    if !matches!(
        v1::LoopbackAddress::try_from(address),
        Ok(v1::LoopbackAddress::Ipv4 | v1::LoopbackAddress::Ipv6)
    ) || port == 0
        || port > u32::from(u16::MAX)
    {
        return Err(WireViolation::InvalidValue);
    }
    origin_path(base_path)
}

fn proxy_request(value: &v1::RequestProxy, limits: DecodeLimits) -> Result<(), WireViolation> {
    uuid(value.proxy_session_uuid.as_ref())?;
    uuid(value.stream_uuid.as_ref())?;
    token(&value.method, 32)?;
    origin_path(&value.relative_path)?;
    headers(&value.headers)?;
    chunk(0, &value.body, limits)
}

fn headers(values: &[v1::Header]) -> Result<(), WireViolation> {
    let total = values.iter().try_fold(0_usize, |total, h| {
        total.checked_add(h.name.len())?.checked_add(h.value.len())
    });
    if values.len() > 128 || total.is_none_or(|size| size > 32_768) {
        return Err(WireViolation::InvalidValue);
    }
    for value in values {
        token(&value.name, 256)?;
        if value
            .value
            .bytes()
            .any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
        {
            return Err(WireViolation::InvalidValue);
        }
    }
    Ok(())
}

fn state(value: i32) -> Result<(), WireViolation> {
    match v1::OperationState::try_from(value) {
        Ok(v1::OperationState::Unspecified) | Err(_) => Err(WireViolation::InvalidValue),
        Ok(_) => Ok(()),
    }
}

fn failure(value: &v1::Failure) -> Result<(), WireViolation> {
    let code = v1::ErrorCode::try_from(value.code).map_err(|_| WireViolation::InvalidValue)?;
    let retry =
        v1::RetryDisposition::try_from(value.retry).map_err(|_| WireViolation::InvalidValue)?;
    if code == v1::ErrorCode::Unspecified
        || retry == v1::RetryDisposition::Unspecified
        || value.message.len() > 1024
        || (code == v1::ErrorCode::OutcomeIndeterminate && retry != v1::RetryDisposition::Never)
    {
        return Err(WireViolation::InvalidValue);
    }
    failure_detail(code, value.detail.as_ref())
}

fn terminal_output(value: &v1::TerminalOutput, limits: DecodeLimits) -> Result<(), WireViolation> {
    uuid(value.terminal_session_uuid.as_ref())?;
    chunk(value.offset, &value.data, limits)?;
    if !matches!(v1::OutputChannel::try_from(value.channel), Ok(c) if c != v1::OutputChannel::Unspecified)
        || value.retained_base > value.offset
        || value.output_end
            < value.offset.saturating_add(
                u64::try_from(value.data.len()).map_err(|_| WireViolation::InvalidChunk)?,
            )
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn terminal_session(value: &v1::TerminalSession) -> Result<(), WireViolation> {
    uuid(value.terminal_session_uuid.as_ref())?;
    let state =
        v1::TerminalState::try_from(value.state).map_err(|_| WireViolation::InvalidValue)?;
    if value.os_pid == 0
        || value.retained_base > value.output_end
        || state == v1::TerminalState::Unspecified
        || (state == v1::TerminalState::Running
            && (value.exit_code.is_some() || value.output_complete == Some(true)))
        || (state == v1::TerminalState::Exited && value.exit_code.is_none())
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn terminal_event(value: &v1::TerminalEvent, limits: DecodeLimits) -> Result<(), WireViolation> {
    uuid(value.terminal_session_uuid.as_ref())?;
    let nested = match value.event.as_ref().ok_or(WireViolation::MissingPayload)? {
        v1::terminal_event::Event::Output(output) => {
            terminal_output(output, limits)?;
            &output.terminal_session_uuid
        }
        v1::terminal_event::Event::Exited(session) => {
            terminal_session(session)?;
            if session.state == i32::from(v1::TerminalState::Running) {
                return Err(WireViolation::InvalidValue);
            }
            &session.terminal_session_uuid
        }
    };
    if nested != &value.terminal_session_uuid {
        return Err(WireViolation::InvalidUuid);
    }
    Ok(())
}

fn transfer_status(value: &v1::TransferStatus) -> Result<(), WireViolation> {
    uuid(value.transfer_uuid.as_ref())?;
    let direction = v1::TransferDirection::try_from(value.direction)
        .map_err(|_| WireViolation::InvalidValue)?;
    let state =
        v1::TransferState::try_from(value.state).map_err(|_| WireViolation::InvalidValue)?;
    if value.acknowledged_offset > value.declared_size
        || direction == v1::TransferDirection::Unspecified
        || state == v1::TransferState::Unspecified
        || (value.resumable && state != v1::TransferState::Active)
        || (!value.sha256.is_empty() && value.sha256.len() != 32)
        || (state == v1::TransferState::Completed
            && (value.acknowledged_offset != value.declared_size || value.sha256.len() != 32))
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn transfer_event(value: &v1::TransferEvent) -> Result<(), WireViolation> {
    let status = value.status.as_ref().ok_or(WireViolation::InvalidValue)?;
    transfer_status(status)?;
    match v1::TransferState::try_from(status.state).map_err(|_| WireViolation::InvalidValue)? {
        v1::TransferState::Active | v1::TransferState::Completed | v1::TransferState::Cancelled => {
            if value.failure.is_some() {
                return Err(WireViolation::InvalidValue);
            }
            Ok(())
        }
        v1::TransferState::Failed => {
            operation_status(v1::OperationState::Failed.into(), value.failure.as_ref())
        }
        v1::TransferState::Expired => {
            failure_code(value.failure.as_ref(), v1::ErrorCode::DeadlineExceeded)
        }
        v1::TransferState::Unspecified => Err(WireViolation::InvalidValue),
    }
}

fn proxy_session(value: &v1::ProxySession) -> Result<(), WireViolation> {
    uuid(value.proxy_session_uuid.as_ref())?;
    proxy_target(value.address, value.port, &value.base_path)
}

fn proxy_event(value: &v1::ProxyEvent, limits: DecodeLimits) -> Result<(), WireViolation> {
    uuid(value.proxy_session_uuid.as_ref())?;
    uuid(value.stream_uuid.as_ref())?;
    match value.event.as_ref().ok_or(WireViolation::MissingPayload)? {
        v1::proxy_event::Event::Head(value) => {
            if !(100..=599).contains(&value.status) {
                return Err(WireViolation::InvalidValue);
            }
            headers(&value.headers)
        }
        v1::proxy_event::Event::Body(value) => chunk(value.offset, &value.data, limits),
        v1::proxy_event::Event::Complete(_) => Ok(()),
        v1::proxy_event::Event::Failure(value) => failure(value),
    }
}

fn resume_request(value: &v1::ResumeRequest) -> Result<(), WireViolation> {
    unique_ids(value.terminal_session_uuids.iter().map(Some))?;
    unique_ids(value.transfer_uuids.iter().map(Some))?;
    unique_ids(value.accepted_operation_uuids.iter().map(Some))
}

fn resume_response(value: &v1::ResumeResponse) -> Result<(), WireViolation> {
    terminal_list(&value.terminals)?;
    unique_ids(value.transfers.iter().map(|v| v.transfer_uuid.as_ref()))?;
    value.transfers.iter().try_for_each(transfer_status)?;
    unique_ids(value.operations.iter().map(|v| v.operation_uuid.as_ref()))?;
    for operation in &value.operations {
        operation_status(operation.state, operation.failure.as_ref())?;
    }
    Ok(())
}

fn command_result(value: &v1::CommandResult, limits: DecodeLimits) -> Result<(), WireViolation> {
    use v1::command_result::Result;
    let result = value.result.as_ref().ok_or(WireViolation::MissingPayload)?;
    let failure_value = match result {
        Result::Failure(value) => Some(value),
        _ => None,
    };
    operation_status(value.state, failure_value)?;
    if matches!(
        v1::OperationState::try_from(value.state),
        Ok(v1::OperationState::Accepted | v1::OperationState::Running)
    ) {
        return Err(WireViolation::InvalidValue);
    }
    match result {
        Result::Acknowledged(_) => Ok(()),
        Result::FileInfo(value) => file_info(value),
        Result::Directory(value) => directory_list(value),
        Result::Edit(value) => positive(value.replacements),
        Result::Terminal(value) => terminal_session(value),
        Result::Terminals(value) => terminal_list(&value.sessions),
        Result::TerminalOutput(value) => terminal_output(value, limits),
        Result::Transfer(value) => transfer_status(value),
        Result::TransferChunk(value) => {
            uuid(value.transfer_uuid.as_ref())?;
            chunk(value.offset, &value.data, limits)
        }
        Result::FileContents(value) => file_contents(value, limits),
        Result::Search(value) => search_status(value),
        Result::SearchResults(value) => search_results(value),
        Result::Searches(value) => search_list(&value.searches),
        Result::Proxy(value) => proxy_session(value),
        Result::Proxies(value) => proxy_list(&value.sessions),
        Result::Failure(value) => failure(value),
    }
}

fn token(value: &str, maximum: usize) -> Result<(), WireViolation> {
    nonempty(value, maximum)?;
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn accepted_state(value: i32) -> Result<(), WireViolation> {
    match v1::OperationState::try_from(value) {
        Ok(v1::OperationState::Accepted | v1::OperationState::Running) => Ok(()),
        _ => Err(WireViolation::InvalidValue),
    }
}

fn operation_status(value: i32, error: Option<&v1::Failure>) -> Result<(), WireViolation> {
    state(value)?;
    match v1::OperationState::try_from(value).map_err(|_| WireViolation::InvalidValue)? {
        v1::OperationState::Accepted
        | v1::OperationState::Running
        | v1::OperationState::Completed => {
            if error.is_some() {
                return Err(WireViolation::InvalidValue);
            }
            Ok(())
        }
        v1::OperationState::Failed => {
            let error = error.ok_or(WireViolation::InvalidValue)?;
            failure(error)?;
            if matches!(
                v1::ErrorCode::try_from(error.code),
                Ok(v1::ErrorCode::Cancelled | v1::ErrorCode::OutcomeIndeterminate)
            ) {
                return Err(WireViolation::InvalidValue);
            }
            Ok(())
        }
        v1::OperationState::Cancelled => failure_code(error, v1::ErrorCode::Cancelled),
        v1::OperationState::Indeterminate => {
            failure_code(error, v1::ErrorCode::OutcomeIndeterminate)
        }
        v1::OperationState::Unspecified => Err(WireViolation::InvalidValue),
    }
}

fn failure_code(error: Option<&v1::Failure>, code: v1::ErrorCode) -> Result<(), WireViolation> {
    let error = error.ok_or(WireViolation::InvalidValue)?;
    failure(error)?;
    if error.code != i32::from(code) {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn file_info(value: &v1::FileInfo) -> Result<(), WireViolation> {
    path(&value.path)?;
    let kind = v1::FileKind::try_from(value.kind).map_err(|_| WireViolation::InvalidValue)?;
    if kind == v1::FileKind::Unspecified
        || (value.line_count.is_some() && kind != v1::FileKind::File)
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn search_status(value: &v1::SearchStatus) -> Result<(), WireViolation> {
    uuid(value.search_uuid.as_ref())?;
    if !matches!(v1::SearchState::try_from(value.state), Ok(s) if s != v1::SearchState::Unspecified)
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}

fn unique_ids<'a>(values: impl Iterator<Item = Option<&'a v1::Uuid>>) -> Result<(), WireViolation> {
    let mut seen = std::collections::HashSet::new();
    for value in values {
        uuid(value)?;
        if !seen.insert(&value.ok_or(WireViolation::InvalidUuid)?.value) {
            return Err(WireViolation::InvalidUuid);
        }
    }
    Ok(())
}

fn terminal_list(values: &[v1::TerminalSession]) -> Result<(), WireViolation> {
    unique_ids(values.iter().map(|v| v.terminal_session_uuid.as_ref()))?;
    values.iter().try_for_each(terminal_session)
}

fn search_list(values: &[v1::SearchStatus]) -> Result<(), WireViolation> {
    unique_ids(values.iter().map(|v| v.search_uuid.as_ref()))?;
    values.iter().try_for_each(search_status)
}

fn proxy_list(values: &[v1::ProxySession]) -> Result<(), WireViolation> {
    unique_ids(values.iter().map(|v| v.proxy_session_uuid.as_ref()))?;
    values.iter().try_for_each(proxy_session)
}

fn failure_detail(
    code: v1::ErrorCode,
    detail: Option<&v1::failure::Detail>,
) -> Result<(), WireViolation> {
    use v1::failure::Detail;
    match (code, detail) {
        (v1::ErrorCode::CursorGap, Some(Detail::CursorGap(v)))
            if v.requested < v.retained_base && v.retained_base <= v.end =>
        {
            Ok(())
        }
        (v1::ErrorCode::ResourceExhausted, Some(Detail::LimitExceeded(v))) if v.maximum > 0 => {
            nonempty(&v.resource, 128)
        }
        (v1::ErrorCode::CursorGap, _) | (_, Some(_)) => Err(WireViolation::InvalidValue),
        (_, None) => Ok(()),
    }
}

fn directory_list(value: &v1::DirectoryList) -> Result<(), WireViolation> {
    value.entries.iter().try_for_each(file_info)?;
    if value.truncated {
        nonempty(&value.next_cursor, 4096)
    } else if value.next_cursor.is_empty() {
        Ok(())
    } else {
        Err(WireViolation::InvalidValue)
    }
}

fn file_contents(value: &v1::FileContents, limits: DecodeLimits) -> Result<(), WireViolation> {
    let offset = u64::try_from(value.line_offset).map_err(|_| WireViolation::InvalidValue)?;
    if offset > value.total_lines {
        return Err(WireViolation::InvalidValue);
    }
    chunk(0, &value.data, limits)
}

fn search_results(value: &v1::SearchResults) -> Result<(), WireViolation> {
    let status = value.status.as_ref().ok_or(WireViolation::InvalidValue)?;
    search_status(status)?;
    for item in &value.matches {
        path(&item.path)?;
        if item.line_number == Some(0) {
            return Err(WireViolation::InvalidValue);
        }
    }
    let count = u64::try_from(value.matches.len()).map_err(|_| WireViolation::InvalidValue)?;
    if count > value.next_offset
        || value.next_offset > status.result_count
        || value.truncated != (value.next_offset < status.result_count)
    {
        return Err(WireViolation::InvalidValue);
    }
    Ok(())
}
