#!/usr/bin/env python3
"""Exercise actual RDC HTTP/MCP requests against an isolated OTLP receiver."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[1]
SERVER = Path(os.environ.get(
    "RDC_E2E_SERVER_BINARY", str(ROOT / "target/debug/rdc-server")
)).resolve()
MARKER = "rdc-fixture-private-command-not-for-telemetry"
DEVICE = "00000000-0000-4000-8000-000000000001"
RECEIVED = []
LOCK = threading.Lock()


class Receiver(BaseHTTPRequestHandler):
    def do_POST(self):
        size = int(self.headers["Content-Length"])
        assert 0 < size <= 2 * 1024 * 1024
        payload = json.loads(self.rfile.read(size))
        with LOCK:
            RECEIVED.append((self.path, payload))
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *_):
        pass


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def request(origin, path, token=None, payload=None):
    headers = {"Accept": "application/json, text/event-stream"}
    if token is not None:
        headers["Authorization"] = "Bearer " + token
    data = None
    if payload is not None:
        data = json.dumps(payload).encode()
        headers.update({
            "Content-Type": "application/json",
            "MCP-Protocol-Version": "2025-11-25",
        })
    req = urllib.request.Request(origin + path, data=data, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=5) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def tool(origin, token, name, arguments):
    status, response = request(origin, "/mcp", token, {
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
    assert status == 200 and "result" in response, (name, status)
    return response["result"]


def wait_ready(origin, process):
    for _ in range(100):
        if process.poll() is not None:
            raise RuntimeError("isolated RDC server exited before readiness")
        try:
            if request(origin, "/api/v1/devices")[0] == 401:
                return
        except (OSError, urllib.error.URLError):
            pass
        time.sleep(0.05)
    raise RuntimeError("isolated RDC server readiness timed out")


def metric_points(name):
    for path, body in RECEIVED:
        if path != "/v1/metrics":
            continue
        for resource in body.get("resourceMetrics", []):
            for scope in resource.get("scopeMetrics", []):
                for metric in scope.get("metrics", []):
                    if metric["name"] != name:
                        continue
                    data = metric.get("sum") or metric.get("histogram") or {}
                    for point in data.get("dataPoints", []):
                        attrs = {a["key"]: a["value"].get("stringValue")
                                 for a in point.get("attributes", [])}
                        yield attrs, point


def operations():
    """Return bounded (transport, operation, outcome) observations."""
    return {tuple(attrs.get(k) for k in ("transport", "operation", "outcome"))
            for attrs, _ in metric_points("rdc.requests")}


def verify(token):
    expected = {
        ("mcp", "list_devices", "ok"),
        ("mcp", "start_process", "error"),
        ("http", "list_devices", "denied"),
        ("http", "list_devices", "ok"),
    }
    observed = operations()
    assert expected <= observed, f"missing real operation metrics: {expected - observed}"
    paths = {path for path, _ in RECEIVED}
    assert {"/v1/traces", "/v1/metrics", "/v1/logs"} <= paths, paths
    exported = json.dumps(RECEIVED)
    assert MARKER not in exported and token not in exported and DEVICE not in exported
    assert "rdc.request.duration" in exported, "missing operation latency histogram"
    spans = set()
    log_trace_ids = set()
    for path, body in RECEIVED:
        if path == "/v1/traces":
            for resource in body.get("resourceSpans", []):
                for scope in resource.get("scopeSpans", []):
                    for span in scope.get("spans", []):
                        if span.get("name") == "rdc.operation":
                            spans.add(span["traceId"])
        elif path == "/v1/logs":
            for resource in body.get("resourceLogs", []):
                for scope in resource.get("scopeLogs", []):
                    for log in scope.get("logRecords", []):
                        if log.get("traceId"):
                            log_trace_ids.add(log["traceId"])
    assert spans & log_trace_ids, "missing correlated real operation spans/logs"
    print("PASS actual HTTP/MCP results, counts, latency, trace/log correlation and redaction")


def verify_wss():
    expected = {
        ("wss", "control_auth", "ok"),
        ("wss", "control_attach", "ok"),
        ("wss", "data_auth", "ok"),
        ("wss", "data_attach", "ok"),
        ("wss", "control_auth", "denied"),
        ("mcp", "start_process", "ok"),
        ("mcp", "download_file", "ok"),
        ("mcp", "upload_file", "ok"),
    }
    observed = operations()
    assert expected <= observed, f"missing WSS/operation metrics: {expected - observed}"
    events = {(a.get("channel"), a.get("event"))
              for a, _ in metric_points("rdc.wss.channel.events")}
    for channel in ("control", "data"):
        assert (channel, "connected") in events, events
        assert (channel, "disconnected") in events, events
    active = {}
    for attrs, point in metric_points("rdc.wss.active_channels"):
        channel = attrs["channel"]
        current = (int(point["timeUnixNano"]), int(point["asInt"]))
        if channel not in active or current[0] >= active[channel][0]:
            active[channel] = current
    assert {k: v[1] for k, v in active.items()} == {"control": 0, "data": 0}, active
    assert list(metric_points("rdc.wss.channel.duration")), "missing channel lifetime"
    exported = json.dumps(RECEIVED)
    for private in ("fixture-message", "rdc-e2e-http-ok", "e2e-loopback-device"):
        assert private not in exported, "private fixture data exported"
    print("PASS actual control/data WSS lifecycle, admission failures, active counts and redaction")
    verify_client_reports()


def verify_client_reports():
    reports = {(a.get("operation"), a.get("outcome"))
               for a, _ in metric_points("rdc.client.command.reports")}
    assert {("start_terminal", "ok"), ("read_terminal", "ok"),
            ("begin_upload", "ok"), ("begin_download", "ok")} <= reports, reports
    durations = list(metric_points("rdc.client.command.handler.duration"))
    assert durations and all(int(point["count"]) > 0 for _, point in durations)
    spans = {}
    logs = set()
    for path, body in RECEIVED:
        if path == "/v1/traces":
            for resource in body.get("resourceSpans", []):
                for scope in resource.get("scopeSpans", []):
                    for span in scope.get("spans", []):
                        spans[(span["traceId"], span["spanId"])] = span
        elif path == "/v1/logs":
            for resource in body.get("resourceLogs", []):
                for scope in resource.get("scopeLogs", []):
                    for log in scope.get("logRecords", []):
                        if log.get("body", {}).get("stringValue") == "RDC client handler report received":
                            logs.add((log.get("traceId"), log.get("spanId")))
    correlated = set()
    for identity, span in spans.items():
        if span.get("name") != "rdc.device.command":
            continue
        attributes = {a["key"]: a["value"] for a in span.get("attributes", [])}
        if attributes.get("trace_context_echoed", {}).get("boolValue") is not True:
            continue
        elapsed = int(attributes["client_handler_duration_us"]["intValue"])
        assert 0 <= elapsed <= 30_000_000
        parent = spans.get((identity[0], span.get("parentSpanId")))
        if parent and parent.get("name") == "rdc.operation":
            correlated.add(identity)
    assert correlated & logs, "no native handler report correlated to MCP/server trace and log"
    print("PASS native handler timing, bounded operation labels and echoed W3C context correlated in OTLP")


def run_wss(env):
    assert os.name == "posix", "existing WSS fixture requires Linux"
    target = SERVER.parent.parent
    assert SERVER == target / "debug/rdc-server", "use the native debug server"
    with LOCK:
        RECEIVED.clear()
    environment = dict(env)
    environment["CARGO_TARGET_DIR"] = str(target)
    environment["RDC_E2E_CLIENT_BINARY"] = str(target / "debug/rdc-client")
    subprocess.run(
        ["python3", str(ROOT / "scripts/test-live-wss-e2e.py")],
        env=environment, cwd=ROOT, timeout=180, check=True,
    )
    verify_wss()


class FailingCollector(BaseHTTPRequestHandler):
    attempted = threading.Event()

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        self.attempted.set()
        self.send_response(503)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *_):
        pass


def isolated_server(env, exercise, expect_incomplete=False):
    with tempfile.TemporaryDirectory(prefix="rdc-telemetry-") as directory:
        token = subprocess.check_output(
            [str(SERVER), "local-api-token"], env=env, cwd=directory, text=True
        ).strip()
        port = free_port()
        origin = f"http://127.0.0.1:{port}"
        with open(Path(directory) / "server.log", "w+", encoding="utf-8") as log:
            process = subprocess.Popen(
                [str(SERVER), "serve", "--bind", f"127.0.0.1:{port}", "--ephemeral"],
                env=env, cwd=directory, stdout=log, stderr=log,
            )
            try:
                wait_ready(origin, process)
                exercise(origin, token)
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGTERM if os.name == "posix" else signal.SIGINT)
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    raise
            assert process.returncode == 0, "graceful server shutdown failed"
            log.seek(0)
            incomplete = "rdc-server: telemetry shutdown incomplete" in log.read()
            assert incomplete == expect_incomplete, "unexpected telemetry shutdown diagnosis"
        return token


def exercise_healthy(origin, token):
    assert request(origin, "/api/v1/devices", token)[0] == 200
    assert not tool(origin, token, "list_devices", {}).get("isError", False)
    denied = tool(origin, token, "start_process", {
        "device_id": DEVICE, "command": MARKER,
    })
    assert denied.get("isError") is True


def exercise_outage(origin, token):
    # Force export of a full batch rather than waiting only for shutdown.
    for _ in range(140):
        assert not tool(origin, token, "list_devices", {}).get("isError", False)
    assert FailingCollector.attempted.wait(8), "collector failure was not exercised"
    assert not tool(origin, token, "list_devices", {}).get("isError", False)


def with_collector(handler, exercise):
    collector = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=collector.serve_forever, daemon=True)
    thread.start()
    env = {k: v for k, v in os.environ.items()
           if k in ("PATH", "HOME", "SYSTEMROOT", "WINDIR", "TMP", "TEMP")}
    env.update({
        "RDC_ENCRYPTION_KEY": "42" * 32,
        "OTEL_EXPORTER_OTLP_ENDPOINT": f"http://127.0.0.1:{collector.server_port}",
        "OTEL_EXPORTER_OTLP_PROTOCOL": "http/json",
    })
    try:
        exercise(env)
    finally:
        collector.shutdown()
        collector.server_close()
        thread.join(timeout=5)


def run_healthy(env):
    verify(isolated_server(env, exercise_healthy))
    if os.environ.get("RDC_E2E_TELEMETRY_WSS") == "1":
        run_wss(env)


def run_outage(env):
    isolated_server(env, exercise_outage, expect_incomplete=True)
    print("PASS 141 authenticated MCP calls and bounded graceful shutdown during OTLP 503 outage")


def main():
    with_collector(Receiver, run_healthy)
    with_collector(FailingCollector, run_outage)


if __name__ == "__main__":
    main()
