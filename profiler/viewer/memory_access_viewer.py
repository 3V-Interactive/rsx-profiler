#!/usr/bin/env python3
"""
Records, explores, and renders the Wasm memory accesses of PocketIC canisters.

PocketIC can record which Wasm pages (64 KiB) of the heap of a canister every
message execution accessed (read or written) and dirtied (wrote). This tool
talks to the HTTP interface of a PocketIC server to control the recording, and
turns recorded traces into an interactive HTML report or a video.

    # Control the recording on PocketIC instance 0.
    memory_access_viewer.py start --server http://127.0.0.1:8080 --canister <canister id>
    ...run the workload...
    memory_access_viewer.py fetch --server http://127.0.0.1:8080 --canister <canister id> -o trace.json
    memory_access_viewer.py stop  --server http://127.0.0.1:8080 --canister <canister id>

    # Explore and render a trace.
    memory_access_viewer.py html trace.json -o report.html
    memory_access_viewer.py video trace.json -o trace.mp4 --duration 60

    # Watch the traces of all instances live in the browser (the PocketIC
    # server serves the web app and an API for agents on another port).
    memory_access_viewer.py viewer --server http://127.0.0.1:8080 --port 8090

    # Capture memory at an explicit boundary, then download a byte image.
    memory_access_viewer.py snapshot --server http://127.0.0.1:8080 --canister <canister id> -o before.json
    memory_access_viewer.py image --viewer http://127.0.0.1:8090 --snapshot-id <UUID> -o heap.png

All commands except `video` only need the Python standard library. The `video`
command needs `numpy`, `Pillow`, and `ffmpeg`.
"""

import argparse
import base64
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
VIEWER_TEMPLATE = os.path.join(HERE, "viewer.html")
DATA_PLACEHOLDER = '<script type="application/json" id="trace-data">null</script>'
MAX_SAFE_JS_INTEGER = (1 << 53) - 1
MAX_U64 = (1 << 64) - 1
# Bound the dense working arrays used by video rendering. A narrow --pages
# window still works when a wasm64 heap has a very large address space.
MAX_VIDEO_PAGES = 4_000_000


# ----------------------------------------------------------------------------
# Principals


def principal_from_text(text):
    """Decodes the textual representation of a principal into its bytes."""
    s = text.strip().replace("-", "").upper()
    raw = base64.b32decode(s + "=" * (-len(s) % 8))
    checksum, body = raw[:4], raw[4:]
    if len(raw) < 4 or len(body) > 29:
        raise ValueError(f"invalid principal length: {text}")
    if zlib.crc32(body).to_bytes(4, "big") != checksum:
        raise ValueError(f"invalid principal (checksum mismatch): {text}")
    return body


def principal_to_text(body):
    """Encodes the bytes of a principal into its textual representation."""
    raw = zlib.crc32(body).to_bytes(4, "big") + body
    s = base64.b32encode(raw).decode().lower().rstrip("=")
    return "-".join(s[i : i + 5] for i in range(0, len(s), 5))


# ----------------------------------------------------------------------------
# PocketIC HTTP interface


class PocketIcError(Exception):
    pass


class PocketIc:
    """A minimal client for an instance of a PocketIC server."""

    def __init__(self, server, instance, timeout=300.0):
        self.server = server.rstrip("/") + "/"
        self.instance = instance
        self.timeout = timeout

    def _http(self, method, url, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(url, data=data, method=method)
        if data is not None:
            request.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                return response.status, response.read()
        except urllib.error.HTTPError as err:
            return err.code, err.read()
        except urllib.error.URLError as err:
            raise PocketIcError(f"cannot reach the PocketIC server at {self.server}: {err.reason}") from err

    @staticmethod
    def _error_message(payload):
        try:
            return json.loads(payload).get("message", payload.decode(errors="replace"))
        except (ValueError, AttributeError):
            return payload.decode(errors="replace")

    def post(self, endpoint, body):
        """Runs an operation on the instance, retrying while it is busy."""
        url = f"{self.server}instances/{self.instance}/{endpoint}"
        deadline = time.monotonic() + self.timeout
        delay = 0.01
        while True:
            status, payload = self._http("POST", url, body)
            if status == 200:
                return json.loads(payload) if payload else None
            if status == 409:  # Busy with a different operation: retry.
                conflict = json.loads(payload) if payload else {}
                if not isinstance(conflict, dict) or not {"state_label", "op_id"} <= conflict.keys():
                    raise PocketIcError(f"{endpoint} failed with HTTP {status}: {self._error_message(payload)}")
                if time.monotonic() > deadline:
                    raise PocketIcError("the PocketIC instance stayed busy for too long")
                time.sleep(delay)
                delay = min(1.0, delay * 2)
                continue
            if status == 202:  # Started: poll for the result.
                started = json.loads(payload)
                return self._await(started["state_label"], started["op_id"], deadline)
            raise PocketIcError(f"{endpoint} failed with HTTP {status}: {self._error_message(payload)}")

    def _await(self, state_label, op_id, deadline):
        path = f"{urllib.parse.quote(state_label, safe='')}/{urllib.parse.quote(op_id, safe='')}"
        while True:
            status, payload = self._http("GET", f"{self.server}read_graph/{path}")
            if status == 200:
                self._http("DELETE", f"{self.server}prune_graph/{path}")
                return json.loads(payload) if payload else None
            if status != 404:
                raise PocketIcError(f"polling failed with HTTP {status}: {self._error_message(payload)}")
            if time.monotonic() > deadline:
                raise PocketIcError("timed out waiting for the operation")
            time.sleep(0.05)

    def canister_call(self, endpoint, canister_id, **fields):
        body = {"canister_id": base64.b64encode(principal_from_text(canister_id)).decode(), **fields}
        return self.post(endpoint, body)

    def serve_viewer(self, port=None, ip_addr=None):
        """Serves the memory access viewer of the server unless it is served already and returns its URL."""
        status, payload = self._http("POST", f"{self.server}memory_access_viewer", {"port": port, "ip_addr": ip_addr})
        if status != 200:
            raise PocketIcError(f"serving the viewer failed with HTTP {status}: {self._error_message(payload)}")
        info = json.loads(payload)
        host = {"0.0.0.0": "127.0.0.1", "::": "::1"}.get(info["ip_addr"], info["ip_addr"])
        if ":" in host:
            host = f"[{host}]"
        return f"http://{host}:{info['port']}/"


def cmd_start(args):
    client = PocketIc(args.server, args.instance)
    read_mask = getattr(args, "read_mask", False)
    write_mask = getattr(args, "write_mask", False)
    if read_mask or write_mask:
        count = trace_integer(getattr(args, "max_executions", 20), "max_executions")
        if not 1 <= count <= 10_000:
            raise ValueError("max_executions must be between 1 and 10000")
        client.canister_call("update/start_instruction_profiling", args.canister,
                             max_executions=count, read_mask=read_mask, write_mask=write_mask)
        print(f"Started memory-mask and instruction profiling of {args.canister} for {count} executions (reads={read_mask}, writes={write_mask}).")
    else:
        client.canister_call("update/start_memory_access_tracing", args.canister)
        print(f"Started tracing the memory accesses of {args.canister}.")


def cmd_stop(args):
    PocketIc(args.server, args.instance).canister_call("update/stop_memory_access_tracing", args.canister)
    print(f"Stopped tracing the memory accesses of {args.canister}.")


def cmd_clear(args):
    PocketIc(args.server, args.instance).canister_call("update/clear_memory_access_trace", args.canister)
    print(f"Cleared the recorded memory accesses of {args.canister}.")


def cmd_viewer(args):
    url = PocketIc(args.server, None).serve_viewer(args.port, args.ip_addr)
    print(f"The memory access viewer is served at {url}")
    print(f"Agents: {url}llms.txt describes the JSON API and the MCP server at {url}mcp.")


def cmd_fetch(args):
    pic = PocketIc(args.server, args.instance)
    trace = pic.canister_call("read/get_memory_access_trace", args.canister)
    trace = {"canister_id": args.canister, **trace}
    normalize_trace(trace, args.canister)
    atomic_write(args.output, json.dumps(json_safe_integers(trace), separators=(",", ":"), allow_nan=False))
    # Persist the export before any destructive operation. A failed write must
    # leave both the previous export and the server's trace intact.
    if args.clear:
        server_generation = trace.get("server_generation")
        if "trace_generation" not in trace or not isinstance(server_generation, str) or not server_generation.strip():
            raise PocketIcError(f"saved {args.output}, but this server cannot safely clear an exported snapshot; update PocketIC or clear it separately")
        generation = trace_integer(trace["trace_generation"], "trace_generation")
        last = trace_integer(trace["executions"][-1].get("sequence_number"), "last sequence_number") if trace["executions"] else None
        runtime_guard = {}
        if "last_runtime_cost_sequence_number" not in trace:
            raise PocketIcError(f"saved {args.output}, but this server omitted the runtime-cost snapshot cursor; refusing to clear an incomplete snapshot")
        if "last_runtime_cost_sequence_number" in trace:
            runtime_last = trace["last_runtime_cost_sequence_number"]
            runtime_guard["expected_last_runtime_cost_sequence_number"] = None if runtime_last is None else str(trace_integer(runtime_last, "last_runtime_cost_sequence_number"))
        pic.canister_call(
            "update/clear_memory_access_trace", args.canister,
            expected_server_generation=server_generation,
            expected_trace_generation=str(generation),
            expected_last_sequence_number=str(last) if last is not None else None,
            **runtime_guard,
        )
    print(f"Wrote {len(trace['executions'])} executions to {args.output}.")


def snapshot_id(value):
    """Validate snapshot identities before putting them in a viewer URL."""
    try:
        return str(uuid.UUID(str(value)))
    except (ValueError, AttributeError) as err:
        raise ValueError("snapshot id must be a UUID") from err


def viewer_request(viewer, method, path):
    """Call the viewer port, whose JSON API is separate from the server API."""
    parsed = urllib.parse.urlsplit(viewer)
    if parsed.scheme not in ("http", "https") or not parsed.netloc or parsed.query or parsed.fragment:
        raise ValueError("--viewer must be an HTTP(S) viewer URL without a query or fragment")
    client = PocketIc(viewer, None)
    status, payload = client._http(method, viewer.rstrip("/") + "/" + path)
    if status != 200:
        raise PocketIcError(f"memory snapshot {method} failed with HTTP {status}: {client._error_message(payload)}")
    return payload


def cmd_snapshot(args):
    """Capture immutable host memory at an explicit operation boundary."""
    fields = {} if args.label is None else {"label": args.label}
    metadata = PocketIc(args.server, args.instance).canister_call(
        "read/capture_memory_snapshot", args.canister, **fields,
    )
    if not isinstance(metadata, dict) or "snapshot_id" not in metadata:
        raise PocketIcError("capture response did not include snapshot_id")
    identifier = snapshot_id(metadata["snapshot_id"])
    try:
        atomic_write(args.output, json.dumps(json_safe_integers(metadata), separators=(",", ":"), allow_nan=False))
    except OSError as err:
        raise PocketIcError(f"captured memory snapshot {identifier}, but could not save metadata to {args.output}: {err}") from err
    print(f"Captured memory snapshot {identifier}; wrote metadata to {args.output}.")


def cmd_image(args):
    """Download an exact byte image and its interpretation metadata."""
    identifier = snapshot_id(args.snapshot_id)
    start_raw = getattr(args, "start_page", None)
    count_raw = getattr(args, "page_count", None)
    selection = getattr(args, "selection", None) or ("range" if start_raw is not None else "touched")
    memory = args.memory
    if memory not in ("heap", "stable", "both"):
        raise ValueError("memory must be heap, stable or both")
    if selection not in ("touched", "range"):
        raise ValueError("selection must be touched or range")
    query = {"memory": memory, "selection": selection}
    view = getattr(args, "view", "data")
    if view not in ("data", "reads", "writes"):
        raise ValueError("view must be data, reads or writes")
    if view != "data":
        query["view"] = view
    if count_raw is not None:
        count = trace_integer(count_raw, "page_count")
        if not 1 <= count <= 256:
            raise ValueError("page_count must be between 1 and 256")
        query["page_count"] = str(count)
    else:
        count = 256 if selection == "touched" else 1
    if selection == "range":
        if memory == "both":
            raise ValueError("range selection requires --memory heap or stable")
        start = trace_integer(start_raw or "0", "start_page")
        if start + count > MAX_U64:
            raise ValueError("start_page + page_count exceeds the unsigned 64-bit range")
        query["start_page"] = str(start)
    elif start_raw is not None:
        raise ValueError("--start-page is only valid with --selection range")
    elif args.compare_to is None:
        raise ValueError("touched selection requires --compare-to BEFORE")
    for attribute in ("page_offset", "attempt_id", "logical_execution_id"):
        value = getattr(args, attribute, None)
        if value is not None:
            query[attribute] = str(trace_integer(value, attribute))
    if "attempt_id" in query and "logical_execution_id" in query:
        raise ValueError("choose either --attempt-id or --logical-execution-id")
    if args.compare_to is not None:
        query["compare_to"] = snapshot_id(args.compare_to)
    query = urllib.parse.urlencode(query)
    endpoint = f"api/memory-snapshots/{identifier}"
    output = os.fspath(args.output)
    if not output.lower().endswith(".png"):
        raise ValueError("image output must have a .png extension")
    sidecar = os.path.splitext(output)[0] + ".json"
    summary = json.loads(viewer_request(args.viewer, "GET", f"{endpoint}?{query}"))
    if not isinstance(summary, dict):
        raise PocketIcError("memory snapshot summary must be a JSON object")
    png = viewer_request(args.viewer, "GET", f"{endpoint}/image.png?{query}")
    if not png.startswith(b"\x89PNG\r\n\x1a\n"):
        raise PocketIcError("memory snapshot image response is not a PNG")
    metadata_json = json.dumps(json_safe_integers(summary), separators=(",", ":"), allow_nan=False)
    # Fetch and validate both responses before replacing either local export.
    # Readers should consume the matching pair after this command succeeds
    # rather than watch between its two atomic replacements.
    atomic_write_image(output, png, sidecar, metadata_json)
    print(f"Wrote {output} and {sidecar} for memory snapshot {identifier}.")


def cmd_snapshot_delete(args):
    identifier = snapshot_id(args.snapshot_id)
    viewer_request(args.viewer, "DELETE", f"api/memory-snapshots/{identifier}")
    print(f"Deleted memory snapshot {identifier}.")


# ----------------------------------------------------------------------------
# Traces


def stage_export(path, contents):
    """Write an export completely without changing its destination."""
    path = os.path.abspath(path)
    fd, temporary = tempfile.mkstemp(prefix=".memory-access-", dir=os.path.dirname(path))
    try:
        mode = {"mode": "wb"} if isinstance(contents, bytes) else {"mode": "w", "encoding": "utf-8"}
        with os.fdopen(fd, **mode) as f:
            f.write(contents)
            f.flush()
            os.fsync(f.fileno())
    except BaseException:
        os.unlink(temporary)
        raise
    return temporary


def atomic_write(path, contents):
    """Replaces an export only after writing it successfully in the same directory."""
    path = os.path.abspath(path)
    temporary = stage_export(path, contents)
    try:
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def atomic_write_image(image_path, png, metadata_path, metadata_json):
    """Stage both exports and restore old files if a later replace fails."""
    staged, backups, replaced = {}, {}, []
    try:
        for path, contents in ((image_path, png), (metadata_path, metadata_json)):
            path = os.path.abspath(path)
            staged[path] = stage_export(path, contents)
            if os.path.exists(path):
                with open(path, "rb") as previous:
                    backups[path] = stage_export(path, previous.read())
            else:
                backups[path] = None
        try:
            for path, temporary in staged.items():
                os.replace(temporary, path)
                replaced.append(path)
        except OSError:
            for path in reversed(replaced):
                if backups[path] is None:
                    os.unlink(path)
                else:
                    os.replace(backups[path], path)
            raise
    finally:
        for temporary in (*staged.values(), *backups.values()):
            if temporary is not None and os.path.exists(temporary):
                os.unlink(temporary)


def json_safe_integers(value):
    """Keep large integer values exact when a browser parses an exported trace."""
    if isinstance(value, int) and not isinstance(value, bool):
        return str(value) if abs(value) > MAX_SAFE_JS_INTEGER else value
    if isinstance(value, dict):
        return {key: json_safe_integers(item) for key, item in value.items()}
    if isinstance(value, list):
        return [json_safe_integers(item) for item in value]
    return value


def trace_integer(value, label, bits=64):
    """Accept exact JSON integers and decimal strings, never rounded floats."""
    if isinstance(value, str) and re.fullmatch(r"[0-9]+", value):
        value = int(value)
    if isinstance(value, bool) or not isinstance(value, int) or not 0 <= value < 1 << bits:
        raise ValueError(f"{label}: expected an unsigned {bits}-bit integer or decimal string")
    return value


def normalize_runtime_costs(trace, fallback):
    """Validate independently ordered host costs without mixing their units."""
    units = {"cycles", "round_instructions", "execution_instructions", "query_graph_instructions"}
    kinds = {"debit", "prepayment", "refund", "reservation", "release", "transfer"}
    for field in ("runtime_costs", "subnet_runtime_costs", "runtime_cost_totals", "subnet_runtime_cost_totals"):
        if field not in trace:
            continue
        if not isinstance(trace[field], list):
            raise ValueError(f"{fallback}: {field} must be a list")
        for index, event in enumerate(trace[field]):
            label = f"{fallback}: {field} {index + 1}"
            if not isinstance(event, dict) or not isinstance(event.get("rule_id"), str):
                raise ValueError(f"{label}: expected a runtime cost with a string rule_id")
            if event.get("unit") not in units or event.get("kind") not in kinds:
                raise ValueError(f"{label}: unknown runtime cost unit or kind")
            event["amount"] = trace_integer(event.get("amount"), f"{label}: amount", 128)
            for key in ("nominal_cycles", "events"):
                if key in event and event[key] is not None:
                    event[key] = trace_integer(event[key], f"{label}: {key}", 128)
            for key in ("sequence_number", "time_nanos", "round", "call_context_id", "callback_id", "payload_bytes", "instructions"):
                if key in event and event[key] is not None:
                    event[key] = trace_integer(event[key], f"{label}: {key}")
            if not field.endswith("_totals") and "sequence_number" not in event:
                raise ValueError(f"{label}: missing sequence_number")
    if trace.get("last_runtime_cost_sequence_number") is not None:
        trace["last_runtime_cost_sequence_number"] = trace_integer(trace["last_runtime_cost_sequence_number"], f"{fallback}: last_runtime_cost_sequence_number")
    for flag in ("runtime_costs_truncated", "subnet_runtime_costs_truncated", "runtime_cost_totals_incomplete", "subnet_runtime_cost_totals_incomplete", "runtime_costs_recording", "dropped_instructions_incomplete"):
        if flag in trace and not isinstance(trace[flag], bool):
            raise ValueError(f"{fallback}: {flag} must be a boolean")


def normalize_profile_origins(execution, label):
    """Keep native PCs, Wasm offsets and execution-local call paths exact."""
    profile = execution.get("instruction_profile")
    if profile is None:
        return
    if not isinstance(profile, dict):
        raise ValueError(f"{label}: instruction_profile must be an object")
    for flag in ("page_details_truncated", "stack_details_truncated", "module_origin_map_truncated", "module_origin_map_unavailable"):
        if flag in profile and not isinstance(profile[flag], bool):
            raise ValueError(f"{label}: {flag} must be a boolean")
    for field in ("page_charges", "stacks", "stack_charges"):
        if field not in profile:
            continue
        if not isinstance(profile[field], list):
            raise ValueError(f"{label}: {field} must be a list")
        for index, record in enumerate(profile[field]):
            item = f"{label}: {field} {index + 1}"
            if not isinstance(record, dict):
                raise ValueError(f"{item}: expected an object")
            if field == "page_charges":
                if record.get("memory") not in ("heap", "stable") or record.get("kind") not in ("access", "dirty"):
                    raise ValueError(f"{item}: unknown memory or page debit kind")
                for key in ("region_index", "instructions"):
                    record[key] = trace_integer(record.get(key), f"{item}: {key}")
                for key in ("native_pc", "module_offset"):
                    if record.get(key) is not None:
                        record[key] = trace_integer(record[key], f"{item}: {key}")
            elif field == "stack_charges":
                for key in ("events", "instructions"):
                    record[key] = trace_integer(record.get(key), f"{item}: {key}")
                if not isinstance(record.get("category"), str):
                    raise ValueError(f"{item}: category must be a string")
                if record.get("stack_id") is not None:
                    record["stack_id"] = trace_integer(record["stack_id"], f"{item}: stack_id", 32)
            else:
                record["stack_id"] = trace_integer(record.get("stack_id"), f"{item}: stack_id", 32)
                if not isinstance(record.get("frames"), list) or not isinstance(record.get("truncated", False), bool):
                    raise ValueError(f"{item}: expected frames and a boolean truncation flag")
                for frame_index, frame in enumerate(record["frames"]):
                    frame_label = f"{item}: frame {frame_index + 1}"
                    if not isinstance(frame, dict):
                        raise ValueError(f"{frame_label}: expected an object")
                    frame["instrumented_function_index"] = trace_integer(frame.get("instrumented_function_index"), f"{frame_label}: instrumented_function_index", 32)
                    for key in ("module_offset", "body_offset"):
                        if frame.get(key) is not None:
                            frame[key] = trace_integer(frame[key], f"{frame_label}: {key}")
                    for key in ("function_index", "origin_id", "operator_ordinal"):
                        if frame.get(key) is not None:
                            frame[key] = trace_integer(frame[key], f"{frame_label}: {key}", 32)
            if record.get("origin_id") is not None:
                record["origin_id"] = trace_integer(record["origin_id"], f"{item}: origin_id", 32)
            if field != "stacks" and not isinstance(record.get("origin_evidence"), str):
                raise ValueError(f"{item}: origin_evidence must be a string")


def normalize_execution_lifecycle(execution, label):
    """Validate observed attempt/state metadata without deriving commit from a reply."""
    attempt = execution.get("attempt")
    if attempt is not None:
        if not isinstance(attempt, dict):
            raise ValueError(f"{label}: attempt must be an object")
        for key in ("attempt_id", "slice_count"):
            attempt[key] = trace_integer(attempt.get(key), f"{label}: {key}")
        attempt["total_round_instructions"] = trace_integer(attempt.get("total_round_instructions"), f"{label}: total_round_instructions", 128)
        if attempt.get("status") not in ("completed", "aborted"):
            raise ValueError(f"{label}: unknown attempt status")
        for key in ("slice_details_truncated", "memory_details_available", "instructions_available"):
            if not isinstance(attempt.get(key), bool):
                raise ValueError(f"{label}: {key} must be a boolean")
        if not isinstance(attempt.get("slices"), list):
            raise ValueError(f"{label}: slices must be a list")
        previous = -1
        for row in attempt["slices"]:
            if not isinstance(row, dict):
                raise ValueError(f"{label}: expected a slice object")
            for key in ("slice_index", "instructions"):
                row[key] = trace_integer(row.get(key), f"{label}: slice {key}")
            if row["slice_index"] <= previous:
                raise ValueError(f"{label}: slice indices must be strictly increasing")
            previous = row["slice_index"]
            if row.get("event") not in ("paused_instruction_budget", "paused_dirty_page_copy", "finished"):
                raise ValueError(f"{label}: unknown slice event")
            if row.get("instruction_kind") != "round_instructions":
                raise ValueError(f"{label}: slice work must use round_instructions")
        if len(attempt["slices"]) > attempt["slice_count"]:
            raise ValueError(f"{label}: slice detail exceeds slice_count")
    disposition = execution.get("disposition")
    if disposition is not None:
        if not isinstance(disposition, dict) or disposition.get("state") not in ("pending", "committed", "discarded", "not_applicable"):
            raise ValueError(f"{label}: invalid state disposition")
        if not isinstance(disposition.get("reason"), str):
            raise ValueError(f"{label}: disposition reason must be a string")
        if disposition.get("logical_execution_id") is not None:
            disposition["logical_execution_id"] = trace_integer(disposition["logical_execution_id"], f"{label}: logical_execution_id")


def normalize_trace(trace, fallback):
    """Validate page ranges before they are used as array bounds or counts."""
    trace.setdefault("canister_id", fallback)
    normalize_runtime_costs(trace, fallback)
    logical = trace.get("logical_executions", {})
    if not isinstance(logical, dict):
        raise ValueError(f"{fallback}: logical_executions must be an object")
    for identity, context in logical.items():
        trace_integer(identity, f"{fallback}: logical execution dictionary key")
        if not isinstance(context, dict) or not all(isinstance(context.get(key), str) for key in ("identity", "kind")):
            raise ValueError(f"{fallback}: invalid logical execution context")
        if not isinstance(context.get("retry"), bool):
            raise ValueError(f"{fallback}: logical retry must be a boolean")
        for key in ("time_nanos", "callback_id", "parent_call_context_id"):
            if context.get(key) is not None:
                context[key] = trace_integer(context[key], f"{fallback}: logical {key}")
    trace["wasm_page_size"] = trace_integer(trace.get("wasm_page_size", 65536), f"{fallback}: wasm_page_size")
    if not trace["wasm_page_size"]:
        raise ValueError(f"{fallback}: wasm_page_size must be positive")
    max_pages = (1 << 64) // trace["wasm_page_size"]
    for index, execution in enumerate(trace["executions"]):
        label = f"{fallback}: execution {index + 1}"
        if not isinstance(execution, dict) or not isinstance(execution.get("function"), str):
            raise ValueError(f"{label}: expected an execution with a string function")
        if not isinstance(execution.get("api_type", ""), str):
            raise ValueError(f"{label}: api_type must be a string")
        normalize_profile_origins(execution, label)
        normalize_execution_lifecycle(execution, label)
        for key in ("sequence_number", "call_context_id", "time_nanos", "instructions", "page_access_instructions", "wasm_memory_size"):
            if key in execution and not (key == "call_context_id" and execution[key] is None):
                execution[key] = trace_integer(execution[key], f"{label}: {key}")
        if execution.get("wasm_memory_size", 0) > max_pages:
            raise ValueError(f"{label}: wasm_memory_size exceeds the wasm64 address space")
        if not isinstance(execution.get("dirty_pages_tracked", True), bool):
            raise ValueError(f"{label}: dirty_pages_tracked must be a boolean")
        for key in ("accessed_pages", "dirty_pages"):
            ranges = execution.get(key)
            if not isinstance(ranges, list):
                raise ValueError(f"{label}: {key} must be a list of page ranges")
            normalized, previous = [], 0
            for pair in ranges:
                if not isinstance(pair, (list, tuple)) or len(pair) != 2:
                    raise ValueError(f"{label}: {key} must contain [start, end) pairs")
                start, end = (trace_integer(v, f"{label}: {key}") for v in pair)
                if start < previous or start >= end or end > max_pages:
                    raise ValueError(f"{label}: {key} must contain sorted, disjoint, nonempty wasm64 page ranges")
                normalized.append([start, end])
                previous = end
            execution[key] = normalized
        accessed, cursor = execution["accessed_pages"], 0
        for start, end in execution["dirty_pages"]:
            while cursor < len(accessed) and accessed[cursor][1] <= start:
                cursor += 1
            covered = start
            while cursor < len(accessed) and accessed[cursor][0] <= covered < end:
                covered = max(covered, accessed[cursor][1])
                if covered < end:
                    cursor += 1
            if covered < end:
                raise ValueError(f"{label}: dirty_pages must be a subset of accessed_pages")
        if not execution.get("dirty_pages_tracked", True) and execution["dirty_pages"]:
            raise ValueError(f"{label}: dirty_pages must be empty when writes are not tracked")
    return trace


def load_traces(paths, name=None):
    """Loads canister traces from JSON files written by `fetch` or by the PocketIC library."""
    traces = []

    def visit(obj, fallback):
        if isinstance(obj, list):
            for k, item in enumerate(obj):
                visit(item, f"{fallback} #{k + 1}")
        elif isinstance(obj, dict) and isinstance(obj.get("traces"), list):
            for k, item in enumerate(obj["traces"]):
                visit(item, f"{fallback} #{k + 1}")
        elif isinstance(obj, dict) and isinstance(obj.get("executions"), list):
            trace = dict(obj)
            traces.append(normalize_trace(trace, fallback))
        else:
            raise ValueError(f"{fallback}: not a memory access trace (no `executions` field)")

    for path in paths:
        with open(path, encoding="utf-8") as f:
            visit(json.load(f), name or os.path.splitext(os.path.basename(path))[0])
    return traces


def cmd_html(args):
    traces = load_traces(args.traces, args.name)
    with open(VIEWER_TEMPLATE, encoding="utf-8") as f:
        template = f.read()
    if DATA_PLACEHOLDER not in template:
        raise SystemExit(f"{VIEWER_TEMPLATE} has no data placeholder")
    # `<\/` keeps strings such as "</script>" from closing the data element.
    data = json.dumps(json_safe_integers({"traces": traces}), separators=(",", ":"), allow_nan=False).replace("</", "<\\/")
    html = template.replace(DATA_PLACEHOLDER, f'<script type="application/json" id="trace-data">{data}</script>', 1)
    if args.title:
        safe = args.title.replace("&", "&amp;").replace("<", "&lt;")
        html = html.replace("<title>Memory Access Trace</title>", f"<title>{safe}</title>", 1)
    atomic_write(args.output, html)
    total = sum(len(t["executions"]) for t in traces)
    print(f"Wrote {args.output} ({len(traces)} canister(s), {total} executions).")


# ----------------------------------------------------------------------------
# Video

# The color roles of the viewer: read = categorical slot 1, written = slot 2,
# the blue ramp for heat and recency, neutral chrome otherwise.
THEMES = {
    "dark": {
        "surface": "#1a1a19",
        "ink": "#f0efec",
        "ink-2": "#c3c2b7",
        "muted": "#898781",
        "grid": "#2c2c2a",
        "axis": "#383835",
        "read": "#3987e5",
        "written": "#d95926",
        "footprint": "#52514e",
        "untouched": "#2c2c2a",
        "critical": "#d03b3b",
        # Low -> high (flipped for the dark surface).
        "ramp": [
            "#0d366b",
            "#104281",
            "#184f95",
            "#1c5cab",
            "#256abf",
            "#2a78d6",
            "#3987e5",
            "#5598e7",
            "#6da7ec",
            "#86b6ef",
            "#9ec5f4",
            "#b7d3f6",
            "#cde2fb",
        ],
    },
    "light": {
        "surface": "#fcfcfb",
        "ink": "#0b0b0b",
        "ink-2": "#52514e",
        "muted": "#898781",
        "grid": "#e1e0d9",
        "axis": "#c3c2b7",
        "read": "#2a78d6",
        "written": "#eb6834",
        "footprint": "#c3c2b7",
        "untouched": "#e1e0d9",
        "critical": "#d03b3b",
        "ramp": [
            "#cde2fb",
            "#b7d3f6",
            "#9ec5f4",
            "#86b6ef",
            "#6da7ec",
            "#5598e7",
            "#3987e5",
            "#2a78d6",
            "#256abf",
            "#1c5cab",
            "#184f95",
            "#104281",
            "#0d366b",
        ],
    },
}


def rgb(hex_color):
    h = hex_color.lstrip("#")
    return tuple(int(h[i : i + 2], 16) for i in (0, 2, 4))


def fmt_int(n):
    return f"{int(round(n)):,}"


def fmt_compact(n):
    for limit, suffix in ((1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")):
        if abs(n) >= limit:
            v = n / limit
            return f"{v:.0f}{suffix}" if abs(v) >= 10 else f"{v:.1f}{suffix}"
    return str(int(round(n)))


def fmt_bytes(b):
    units = ["B", "KiB", "MiB", "GiB", "TiB"]
    i = 0
    b = float(b)
    while b >= 1024 and i < len(units) - 1:
        b /= 1024
        i += 1
    if i == 0:
        return f"{int(b)} B"
    return f"{b:.0f} {units[i]}" if b >= 100 else f"{b:.1f} {units[i]}" if b >= 10 else f"{b:.2f} {units[i]}"


def font_path(bold):
    """Returns the path of a sans-serif TrueType font, or None if there is none."""
    if shutil.which("fc-match"):
        pattern = "sans-serif:bold" if bold else "sans-serif"
        result = subprocess.run(["fc-match", "-f", "%{file}", pattern], capture_output=True, text=True, check=False)
        if result.returncode == 0 and result.stdout.lower().endswith((".ttf", ".otf", ".ttc")):
            return result.stdout
    names = (
        ["DejaVuSans-Bold.ttf", "LiberationSans-Bold.ttf", "Arial Bold.ttf", "arialbd.ttf"]
        if bold
        else ["DejaVuSans.ttf", "LiberationSans-Regular.ttf", "Arial.ttf", "arial.ttf"]
    )
    for directory in (
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/Library/Fonts",
        "/System/Library/Fonts",
        "C:/Windows/Fonts",
    ):
        for root, _, files in os.walk(directory):
            for name in names:
                if name in files:
                    return os.path.join(root, name)
    return None


def load_font(size, bold=False):
    from PIL import ImageFont

    path = font_path(bold)
    if path:
        return ImageFont.truetype(path, size)
    try:
        return ImageFont.load_default(size=size)
    except TypeError:  # Pillow < 10.1
        return ImageFont.load_default()


def is_callback(api):
    return "callback" in api or "cleanup" in api


def execution_labels(executions):
    """Names callbacks after the function that started their call context (like the viewer)."""
    first = {}
    for e in executions:
        cc = e.get("call_context_id")
        if cc is not None and cc not in first:
            first[cc] = e
    labels = []
    for e in executions:
        api = e.get("api_type", "")
        origin = first.get(e.get("call_context_id"))
        if is_callback(api) and origin is not None and origin is not e and not is_callback(origin.get("api_type", "")):
            labels.append(f"{origin['function']} ↳ {api}")
        elif is_callback(api):
            labels.append(f"{e['function']} ({api})")
        else:
            labels.append(e["function"])
    return labels


def select_executions(trace, args):
    executions = trace["executions"]
    labels = execution_labels(executions)
    pattern = re.compile(args.function) if args.function else None
    selected = []
    for e, label in zip(executions, labels):
        seq = e.get("sequence_number", 0)
        if args.api and e.get("api_type") not in args.api:
            continue
        if pattern and not pattern.search(label):
            continue
        if args.from_seq is not None and seq < args.from_seq:
            continue
        if args.to_seq is not None and seq > args.to_seq:
            continue
        selected.append((e, label))
    return selected


def page_count(e, key):
    return sum(end - start for start, end in e[key])


def cmd_video(args):
    validate_video_options(args)
    try:
        import numpy as np
        from PIL import Image, ImageDraw
    except ImportError as err:
        raise SystemExit(
            f"The video command needs numpy and Pillow ({err}); install them with `pip install numpy pillow`."
        )
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        raise SystemExit("The video command needs ffmpeg on the PATH.")

    traces = load_traces([args.trace], args.name)
    if not traces:
        raise SystemExit(f"No traces in {args.trace}.")
    if args.canister:
        traces = [t for t in traces if t["canister_id"] == args.canister]
        if not traces:
            raise SystemExit(f"no trace for canister {args.canister} in {args.trace}")
    trace = traces[0]
    page_size = int(trace.get("wasm_page_size", 65536))
    selected = select_executions(trace, args)
    if not selected:
        raise SystemExit("No executions match the filters.")

    theme = THEMES[args.theme]
    W, H = args.width, args.height
    fps = args.fps
    per_frame = args.executions_per_frame
    if args.duration is not None:
        target_frames = args.duration * fps
        per_frame = len(selected) if target_frames < 1 else max(1, math.ceil(len(selected) / target_frames))
    frames = math.ceil(len(selected) / per_frame)

    n_pages = 1
    for e, _ in selected:
        n_pages = max(n_pages, int(e.get("wasm_memory_size", 0)))
        for key in ("accessed_pages", "dirty_pages"):
            for _, end in e[key]:
                n_pages = max(n_pages, int(end))
    # The pages to show: all of them or a range, laid out to fill the frame.
    view_first, view_end = page_range(args.pages, selected, n_pages)
    n_view = view_end - view_first
    if n_view > MAX_VIDEO_PAGES:
        raise SystemExit(f"The video window exceeds {MAX_VIDEO_PAGES:,} pages; select a narrower --pages START:END window.")

    def visible_ranges(e, key):
        for start, end in e[key]:
            if start < view_end and end > view_first:
                yield max(start, view_first) - view_first, min(end, view_end) - view_first

    # Layout: the heap fills the box left of the side panel and above the
    # legend and the timeline.
    u = H / 1080
    pad = int(48 * u)
    side_w = int(380 * u)
    top = pad + int(100 * u)
    timeline_h = int(130 * u)
    below_heap = int(44 * u) + int(40 * u) + timeline_h  # legend, timeline label, timeline
    box_w = W - 3 * pad - side_w
    box_h = H - top - pad - below_heap
    cols, scale = heap_grid(n_view, box_w, box_h, args.columns)
    rows = max(1, math.ceil(n_view / cols))
    heap_w, heap_h = max(1, int(cols * scale)), max(1, int(rows * scale))

    fonts = {
        "title": load_font(int(34 * u), bold=True),
        "subtitle": load_font(int(22 * u)),
        "seq": load_font(int(30 * u), bold=True),
        "label": load_font(int(22 * u), bold=True),
        "value": load_font(int(26 * u), bold=True),
        "small": load_font(int(18 * u)),
    }

    # Palette indices for the heap image.
    SURFACE, UNTOUCHED, FOOTPRINT, READ, WRITTEN = range(5)
    ramp = theme["ramp"]
    lut = np.array(
        [rgb(theme[k]) for k in ("surface", "untouched", "footprint", "read", "written")] + [rgb(c) for c in ramp],
        dtype=np.uint8,
    )
    ramp_base = 5
    ramp_steps = len(ramp) - 1  # step 0 is kept for "near zero"

    def ramp_indices(t):
        return (ramp_base + 1 + np.clip((t * ramp_steps).astype(np.int32), 0, ramp_steps - 1)).astype(np.uint8)

    # Static background: title, legend, and the bars of the mini timeline.
    mode_names = {"execution": "per execution", "cumulative": "cumulative", "heat": "heat map", "recency": "recency"}
    base = Image.new("RGB", (W, H), rgb(theme["surface"]))
    draw = ImageDraw.Draw(base)
    draw.text((pad, pad), "Wasm memory accesses", font=fonts["title"], fill=rgb(theme["ink"]))
    pages = f" · pages {fmt_int(view_first)} – {fmt_int(view_end - 1)}" if n_view < n_pages else ""
    subtitle = (
        f"{trace['canister_id']} · {mode_names[args.mode]} view · {fmt_int(len(selected))} executions{pages}"
        f" · 1 square = {fmt_bytes(page_size)} page"
    )
    draw.text((pad, pad + int(46 * u)), subtitle, font=fonts["subtitle"], fill=rgb(theme["ink-2"]))
    legend_y = top + heap_h + int(18 * u)
    if args.mode in ("heat", "recency"):
        legend = [
            (ramp[-1], "more executions" if args.mode == "heat" else "recent"),
            (ramp[2], "fewer" if args.mode == "heat" else "long ago"),
            (theme["untouched"], "not accessed"),
        ]
    else:
        legend = [(theme["read"], "read"), (theme["written"], "written")]
        if args.mode == "execution":
            legend.append((theme["footprint"], "accessed earlier"))
        legend.append((theme["untouched"], "not accessed"))
    lx = pad
    for color, label in legend:
        draw.rounded_rectangle(
            (lx, legend_y + int(3 * u), lx + int(16 * u), legend_y + int(19 * u)), radius=int(3 * u), fill=rgb(color)
        )
        draw.text((lx + int(24 * u), legend_y), label, font=fonts["small"], fill=rgb(theme["ink-2"]))
        lx += int(24 * u) + int(draw.textlength(label, font=fonts["small"])) + int(28 * u)

    tl_x, tl_y, tl_w, tl_h = pad, legend_y + int(84 * u), W - 2 * pad, timeline_h
    values = [page_count(e, "accessed_pages") for e, _ in selected]
    dirty_values = [page_count(e, "dirty_pages") for e, _ in selected]
    # A log scale keeps small executions visible next to huge ones.
    log_max = math.log1p(max(1, max(values)))

    def bar_y(v):
        return tl_y + tl_h - math.log1p(v) / log_max * (tl_h - 4)

    draw.line((tl_x, tl_y + tl_h, tl_x + tl_w, tl_y + tl_h), fill=rgb(theme["axis"]), width=1)
    columns = tl_w
    k = 0
    for c in range(columns):
        end = min(len(selected), math.ceil((c + 1) / columns * len(selected)))
        best = None
        while k < end:
            if best is None or values[k] > values[best]:
                best = k
            k += 1
        if best is None:
            continue
        x = tl_x + c
        y_acc = bar_y(values[best])
        y_dirty = bar_y(dirty_values[best])
        if dirty_values[best]:
            draw.line((x, y_dirty, x, tl_y + tl_h - 1), fill=rgb(theme["written"]))
        if values[best] > dirty_values[best]:
            draw.line((x, y_acc, x, y_dirty), fill=rgb(theme["read"]))
    draw.text(
        (tl_x, tl_y - int(30 * u)),
        "Pages accessed per execution (log scale)",
        font=fonts["small"],
        fill=rgb(theme["muted"]),
    )
    base_array = np.asarray(base).copy()

    # Running state.
    cum = np.zeros(n_view, dtype=np.uint8)  # 0 untouched, 1 read, 2 written
    last = np.full(n_view, -1, dtype=np.int64)
    counts = np.zeros(n_view, dtype=np.int64)
    if args.mode == "heat":
        total_counts = np.zeros(n_view + 1, dtype=np.int64)
        for e, _ in selected:
            for s, t in visible_ranges(e, "accessed_pages"):
                total_counts[s] += 1
                total_counts[t] -= 1
        heat_max = max(1, int(np.cumsum(total_counts)[:n_view].max()))
    else:
        heat_max = 1

    def heap_indices(position, e):
        mem = max(0, min(n_view, int(e.get("wasm_memory_size", 0)) - view_first))
        view = np.full(n_view, SURFACE, dtype=np.uint8)
        if args.mode == "execution":
            view[:mem] = UNTOUCHED
            view[cum > 0] = FOOTPRINT
            for s, t in visible_ranges(e, "accessed_pages"):
                view[s:t] = READ
            for s, t in visible_ranges(e, "dirty_pages"):
                view[s:t] = WRITTEN
        elif args.mode == "cumulative":
            view[:mem] = UNTOUCHED
            view[cum == 1] = READ
            view[cum == 2] = WRITTEN
        elif args.mode == "heat":
            view[:mem] = UNTOUCHED
            nz = counts > 0
            view[nz] = ramp_indices(np.log1p(counts[nz]) / math.log1p(heat_max))
        else:
            view[:mem] = UNTOUCHED
            nz = last >= 0
            age = position - last[nz]
            view[nz] = ramp_indices(1 - np.log1p(age) / (math.log1p(max(1, position)) + 1e-9) * 0.999)
        idx = np.full(rows * cols, SURFACE, dtype=np.uint8)
        idx[:n_view] = view
        return idx

    def apply(position, e):
        for s, t in visible_ranges(e, "accessed_pages"):
            if args.mode in ("cumulative", "execution"):
                seg = cum[s:t]
                seg[seg == 0] = 1
            last[s:t] = position
            counts[s:t] += 1
        if args.mode == "cumulative":
            for s, t in visible_ranges(e, "dirty_pages"):
                cum[s:t] = 2

    output = args.output
    ext = os.path.splitext(output)[1].lower()
    if ext == ".webm":
        codec = ["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "32", "-pix_fmt", "yuv420p"]
    else:
        codec = ["-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart"]
    command = [
        ffmpeg,
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        f"{W}x{H}",
        "-r",
        str(fps),
        "-i",
        "-",
        *codec,
        output,
    ]
    process = subprocess.Popen(command, stdin=subprocess.PIPE)

    side_x = W - pad - side_w
    started = time.monotonic()
    hold_frames = int(round(args.hold * fps))
    frame_bytes = None
    position = -1
    pipe_failed = False
    try:
        for f in range(frames):
            batch = selected[f * per_frame : (f + 1) * per_frame]
            # In the execution view the footprint shows the pages accessed before the current execution.
            for e, _ in batch[:-1]:
                position += 1
                apply(position, e)
            e, label = batch[-1]
            if args.mode == "execution":
                idx = heap_indices(position + 1, e)
                position += 1
                apply(position, e)
            else:
                position += 1
                apply(position, e)
                idx = heap_indices(position, e)
            heap = lut[idx].reshape(rows, cols, 3)
            if scale >= 1:
                heap = np.repeat(np.repeat(heap, int(scale), axis=0), int(scale), axis=1)
            else:
                heap = np.asarray(Image.fromarray(heap).resize((heap_w, heap_h), Image.NEAREST))
            if scale >= 6:
                # A hairline gap between pages that are large enough to tell apart.
                heap[int(scale) - 1 :: int(scale), :] = rgb(theme["surface"])
                heap[:, int(scale) - 1 :: int(scale)] = rgb(theme["surface"])
            frame = base_array.copy()
            frame[top : top + heap.shape[0], pad : pad + heap.shape[1]] = heap
            cursor_x = tl_x + int((position + 0.5) / len(selected) * tl_w)
            frame[tl_y : tl_y + tl_h, max(tl_x, cursor_x - int(1.5 * u)) : cursor_x + max(2, int(1.5 * u))] = rgb(
                theme["ink"]
            )

            image = Image.fromarray(frame)
            d = ImageDraw.Draw(image)
            if args.mode == "execution" and scale < 10:
                draw_locators(
                    d,
                    [
                        (max(s, view_first) - view_first, min(t, view_end) - view_first)
                        for s, t in e["accessed_pages"]
                        if s < view_end and t > view_first
                    ],
                    cols,
                    scale,
                    pad,
                    top,
                    max(3, int(4 * u)),
                    rgb(theme["ink"]),
                    max(2, int(2 * u)),
                )
            y = top
            d.text(
                (side_x, y),
                f"#{fmt_int(e.get('sequence_number', position))}",
                font=fonts["seq"],
                fill=rgb(theme["ink"]),
            )
            y += int(42 * u)
            # Not every font has the arrow that the viewer uses for callbacks.
            for line_index, line in enumerate(wrap(d, label.replace("↳", "->"), fonts["label"], side_w, 3)):
                d.text((side_x, y + line_index * int(28 * u)), line, font=fonts["label"], fill=rgb(theme["ink"]))
            # Reserve the same label height so the statistics stay in place
            # when execution names wrap to a different number of lines.
            y += 3 * int(28 * u)
            d.text((side_x, y + int(4 * u)), e.get("api_type", ""), font=fonts["small"], fill=rgb(theme["ink-2"]))
            y += int(46 * u)
            n_acc, n_dirty = page_count(e, "accessed_pages"), page_count(e, "dirty_pages")
            tracked = e.get("dirty_pages_tracked", True)
            attempt = e.get("attempt") or {}
            memory_available = attempt.get("memory_details_available", True)
            pages_available = memory_available and not e.get("detail_truncated", False)
            instructions_available = attempt.get("instructions_available", True)
            stats = [
                (theme["read"], fmt_int(n_acc - n_dirty) if pages_available else "n/a", "pages read" if pages_available else "page snapshot unavailable"),
                (
                    theme["written"],
                    fmt_int(n_dirty) if tracked and pages_available else "n/a",
                    "pages written" if tracked else "writes not tracked",
                ),
                (None, fmt_compact(e.get("instructions", 0)) if instructions_available else "n/a", "instructions"),
                (None, fmt_bytes(int(e.get("wasm_memory_size", 0)) * page_size) if memory_available else "n/a", "memory size"),
            ]
            if per_frame > 1:
                stats.append((None, fmt_int(len(batch)), "executions in this frame"))
            for color, value, caption in stats:
                x = side_x
                if color:
                    d.rounded_rectangle(
                        (x, y + int(6 * u), x + int(18 * u), y + int(24 * u)), radius=int(3 * u), fill=rgb(color)
                    )
                    x += int(30 * u)
                d.text((x, y), value, font=fonts["value"], fill=rgb(theme["ink"]))
                d.text((x, y + int(33 * u)), caption, font=fonts["small"], fill=rgb(theme["ink-2"]))
                y += int(76 * u)
            if e.get("outcome") == "error":
                size = int(18 * u)
                d.polygon(
                    [(side_x, y + size + 3 * u), (side_x + size / 2, y + 3 * u), (side_x + size, y + size + 3 * u)],
                    fill=rgb(theme["critical"]),
                )
                d.text((side_x + size + 10 * u, y), "Error", font=fonts["label"], fill=rgb(theme["ink"]))
            frame_bytes = image.tobytes()
            process.stdin.write(frame_bytes)
            if sys.stderr.isatty() and (f % 25 == 0 or f == frames - 1):
                elapsed = time.monotonic() - started
                sys.stderr.write(f"\rRendering frame {f + 1}/{frames} ({elapsed:.0f}s)")
        for _ in range(hold_frames):
            process.stdin.write(frame_bytes)
    except BrokenPipeError:
        pipe_failed = True
    finally:
        try:
            process.stdin.close()
        except BrokenPipeError:
            pipe_failed = True
        process.wait()
    if sys.stderr.isatty():
        sys.stderr.write("\n")
    if process.returncode != 0 or pipe_failed:
        raise SystemExit(f"ffmpeg failed with exit code {process.returncode}")
    seconds = (frames + hold_frames) / fps
    print(f"Wrote {output}: {frames + hold_frames} frames, {seconds:.1f}s, {per_frame} execution(s) per frame.")


def validate_video_options(args):
    """Reject invalid dimensions/rates before allocation or starting ffmpeg."""
    if args.width < 640 or args.height < 360 or args.width % 2 or args.height % 2:
        raise ValueError("The width and height must be even and at least 640 × 360.")
    if args.width * args.height > 33_177_600:
        raise ValueError("Video frames must be no larger than 33,177,600 pixels (8K).")
    if args.fps <= 0 or args.executions_per_frame <= 0:
        raise ValueError("--fps and --executions-per-frame must be positive")
    if args.duration is not None and (not math.isfinite(args.duration) or args.duration <= 0):
        raise ValueError("--duration must be finite and positive")
    if not math.isfinite(args.hold) or args.hold < 0:
        raise ValueError("--hold must be finite and nonnegative")
    if args.columns is not None and args.columns <= 0:
        raise ValueError("--columns must be positive")


def page_range(spec, selected, n_pages):
    """Returns the pages [first, end) selected by `--pages`: all, `START:END`, or `used`."""
    if not spec:
        return 0, n_pages
    if spec == "used":
        starts = [s for e, _ in selected for s, _ in e["accessed_pages"]]
        ends = [t for e, _ in selected for _, t in e["accessed_pages"]]
        return (min(starts), max(ends)) if starts else (0, n_pages)
    try:
        first, end = (int(x) if x else None for x in spec.split(":"))
    except ValueError:
        raise SystemExit(f"--pages must be START:END or `used`, not {spec!r}") from None
    first = max(0, first or 0)
    end = min(n_pages, n_pages if end is None else end)
    if first >= end:
        raise SystemExit(f"--pages {spec} selects no pages (the memory has {n_pages} pages)")
    return first, end


def heap_grid(n_pages, box_w, box_h, columns=None):
    """
    Returns the pages per row and the pixels per page that fit the heap into the box.

    Without a given number of columns, it picks the largest integer number of
    pixels per page with which the heap fits (so that pages stay square).
    """
    if n_pages <= 0 or box_w < 1 or box_h < 1:
        raise ValueError("The heap must have at least one page and fit inside the video frame; increase --width.")
    if columns is not None:
        if columns <= 0:
            raise ValueError("--columns must be positive")
        columns = min(columns, n_pages)
        scale = min(box_w / columns, box_h / math.ceil(n_pages / columns))
        return columns, (int(scale) if scale >= 1 else scale)
    scale = max(1, min(int(box_w), int(box_h), int(math.sqrt(box_w * box_h / n_pages))))
    while scale > 1:
        cols = box_w // scale
        if math.ceil(n_pages / cols) * scale <= box_h:
            return cols, scale
        scale -= 1
    cols = max(1, math.ceil(n_pages / box_h))
    return cols, min(1.0, box_w / cols)


def draw_locators(draw, ranges, cols, scale, x0, y0, pad, color, width, limit=48):
    """Draws rings around the page runs of an execution, unless there are many."""
    boxes = []
    for start, end in ranges:
        for row in range(start // cols, (end - 1) // cols + 1):
            c0 = start % cols if row == start // cols else 0
            c1 = (end - 1) % cols if row == (end - 1) // cols else cols - 1
            boxes.append((c0, row, c1))
            if len(boxes) > limit:
                return
    for c0, row, c1 in boxes:
        x, y = x0 + c0 * scale, y0 + row * scale
        w, h = (c1 - c0 + 1) * scale, scale
        draw.rounded_rectangle((x - pad, y - pad, x + w + pad, y + h + pad), radius=pad, outline=color, width=width)


def wrap(draw, text, font, width, max_lines):
    words, lines, line = text.split(" "), [], ""
    for word in words:
        test = f"{line} {word}".strip()
        if draw.textlength(test, font=font) <= width or not line:
            line = test
        else:
            lines.append(line)
            line = word
            if len(lines) == max_lines:
                break
    if line and len(lines) < max_lines:
        lines.append(line)
    if len(lines) == max_lines and " ".join(lines) != text:
        lines[-1] = lines[-1].rstrip() + "…"
    return lines


# ----------------------------------------------------------------------------
# Command line


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    def server_arg(p):
        p.add_argument(
            "--server",
            default=os.environ.get("POCKET_IC_URL", "http://127.0.0.1:8080"),
            help="URL of the PocketIC server (default: $POCKET_IC_URL or http://127.0.0.1:8080)",
        )

    def server_args(p):
        server_arg(p)
        p.add_argument("--instance", type=int, default=0, help="PocketIC instance (default: 0)")
        p.add_argument("--canister", required=True, help="textual canister id")

    p = sub.add_parser("start", help="start recording the memory accesses of a canister")
    server_args(p)
    p.add_argument("--read-mask", action="store_true", help="also collect logical byte reads and instruction charges (slower diagnostic mode)")
    p.add_argument("--write-mask", action="store_true", help="also collect completed byte writes, including same-value writes (slower diagnostic mode)")
    p.add_argument("--max-executions", type=int, default=20, help="mask execution window, 1–10000 (default: 20)")
    p.set_defaults(run=cmd_start)
    p = sub.add_parser("stop", help="stop recording (keeps the recorded executions)")
    server_args(p)
    p.set_defaults(run=cmd_stop)
    p = sub.add_parser("clear", help="delete the recorded executions of a canister")
    server_args(p)
    p.set_defaults(run=cmd_clear)
    p = sub.add_parser("fetch", help="write the recorded executions of a canister to a JSON file")
    server_args(p)
    p.add_argument("-o", "--output", default="memory_access_trace.json")
    p.add_argument("--clear", action="store_true", help="clear the saved snapshot only if the server trace is unchanged")
    p.set_defaults(run=cmd_fetch)

    p = sub.add_parser("snapshot", help="capture immutable heap/stable memory at an explicit operation boundary")
    server_arg(p)
    p.add_argument("--instance", "--instance-id", type=int, default=0, help="PocketIC instance (default: 0)")
    p.add_argument("--canister", "--canister-id", required=True, help="textual canister id")
    p.add_argument("--label", help="label for this capture boundary")
    p.add_argument("-o", "--output", default="memory_snapshot.json", help="snapshot metadata JSON; memory remains on the server")
    p.set_defaults(run=cmd_snapshot)

    def snapshot_viewer_args(p):
        p.add_argument("--viewer", required=True, help="URL of the live viewer, separate from --server")
        p.add_argument("--snapshot-id", required=True, help="snapshot UUID returned by snapshot capture")

    p = sub.add_parser("image", help="download a byte-level snapshot PNG and matching JSON sidecar")
    snapshot_viewer_args(p)
    p.add_argument("--view", choices=("data", "reads", "writes"), default="data", help="data contents/differences, logical read mask or completed write mask")
    p.add_argument("--memory", choices=("heap", "stable", "both"), default="both")
    p.add_argument("--selection", choices=("touched", "range"), help="default: all observed touched pages; --start-page selects a manual range")
    p.add_argument("--start-page", help="first 64 KiB page for manual range selection, exact unsigned decimal")
    p.add_argument("--page-count", help="maximum pages in one image, 1–256 (default: all touched, up to 256)")
    p.add_argument("--page-offset", help="offset in the sorted touched-page list for pagination")
    p.add_argument("--attempt-id", help="select one physical attempt from the captured interval")
    p.add_argument("--logical-execution-id", help="select a call/install including all its recorded stages")
    p.add_argument("--compare-to", help="earlier snapshot UUID for exact byte differences")
    p.add_argument("-o", "--output", default="memory_snapshot.png", help="PNG output; JSON sidecar uses the same basename")
    p.set_defaults(run=cmd_image)

    p = sub.add_parser("snapshot-delete", help="release a retained host memory snapshot")
    snapshot_viewer_args(p)
    p.set_defaults(run=cmd_snapshot_delete)

    p = sub.add_parser("viewer", help="serve the live web app and the API for agents of the PocketIC server")
    server_arg(p)
    p.add_argument("--port", type=int, help="port to serve the viewer at (default: an arbitrary one)")
    p.add_argument("--ip-addr", help="IP address to serve the viewer at (default: 127.0.0.1)")
    p.set_defaults(run=cmd_viewer)

    p = sub.add_parser("html", help="write an interactive HTML report")
    p.add_argument("traces", nargs="+", help="trace JSON files")
    p.add_argument("-o", "--output", default="memory_access_report.html")
    p.add_argument("--title", help="title of the page")
    p.add_argument("--name", help="name for traces without a canister id")
    p.set_defaults(run=cmd_html)

    p = sub.add_parser("video", help="render a video of the memory accesses with ffmpeg")
    p.add_argument("trace", help="trace JSON file")
    p.add_argument("-o", "--output", default="memory_access_trace.mp4", help="output file (.mp4 or .webm)")
    p.add_argument("--canister", help="canister to render if the file contains several")
    p.add_argument("--name", help="name for traces without a canister id")
    p.add_argument("--mode", choices=["execution", "cumulative", "heat", "recency"], default="execution")
    p.add_argument("--theme", choices=sorted(THEMES), default="dark")
    p.add_argument("--width", type=int, default=1920)
    p.add_argument("--height", type=int, default=1080)
    p.add_argument("--fps", type=int, default=30)
    p.add_argument("--executions-per-frame", type=int, default=1)
    p.add_argument("--duration", type=float, help="target duration in seconds (overrides --executions-per-frame)")
    p.add_argument("--hold", type=float, default=3.0, help="seconds to show the last frame")
    p.add_argument("--columns", type=int, help="pages per row (default: chosen to fill the frame)")
    p.add_argument(
        "--pages",
        help="only show the pages START:END (END excluded, either may be omitted) or `used` "
        "(from the first to the last accessed page); they are laid out to fill the frame",
    )
    p.add_argument("--api", action="append", help="only executions of this API type (repeatable)")
    p.add_argument("--function", help="only executions whose function matches this regular expression")
    p.add_argument("--from-seq", type=int, help="first sequence number")
    p.add_argument("--to-seq", type=int, help="last sequence number")
    p.set_defaults(run=cmd_video)

    args = parser.parse_args(argv)
    try:
        args.run(args)
    except (PocketIcError, ValueError, OSError, re.error) as err:
        raise SystemExit(f"error: {err}")


if __name__ == "__main__":
    main()
