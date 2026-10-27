"""Regression tests for trace exports, wasm64 inputs, and video bounds.

Run with: python3 -m unittest discover -s rs/pocket_ic_server/profiling/viewer
"""

import argparse
import contextlib
import importlib.util
import io
import json
import math
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import memory_access_viewer as viewer


def execution(**fields):
    result = {
        "function": "canister_update test",
        "api_type": "update",
        "sequence_number": 0,
        "instructions": 123,
        "wasm_memory_size": 8,
        "accessed_pages": [[1, 4]],
        "dirty_pages": [[2, 3]],
    }
    result.update(fields)
    return result


def trace(*executions):
    return {"canister_id": "aaaaa-aa", "server_generation": "server-old", "trace_generation": "3", "last_runtime_cost_sequence_number": None, "wasm_page_size": 65536, "executions": list(executions)}


class TraceTests(unittest.TestCase):
    def test_aborted_attempts_keep_exact_round_work_and_authoritative_disposition(self):
        wide = (1 << 64) - 1
        logical = {str(wide): {"identity": "ingress:message", "kind": "update", "retry": False,
            "message_id": "aabb", "callback_id": str(wide), "parent_call_context_id": str(wide), "time_nanos": str(wide)}}
        attempt = {"attempt_id": str(wide), "status": "aborted", "slice_count": "1",
            "total_round_instructions": str((1 << 128) - 1), "slices": [{"slice_index": "0",
                "event": "paused_dirty_page_copy", "instructions": str(wide), "instruction_kind": "round_instructions"}],
            "slice_details_truncated": True, "memory_details_available": False, "instructions_available": False}
        data = {**trace(execution(attempt=attempt, outcome="aborted", instructions=0,
            wasm_memory_size=0, accessed_pages=[], dirty_pages=[], disposition={
                "logical_execution_id": str(wide), "state": "discarded", "reason": "runtime abort"})),
            "logical_executions": logical, "dropped_instructions_incomplete": True}
        exported = viewer.json_safe_integers(viewer.normalize_trace(data, "test"))
        self.assertEqual(exported["executions"][0]["attempt"]["attempt_id"], str(wide))
        self.assertEqual(exported["executions"][0]["attempt"]["total_round_instructions"], str((1 << 128) - 1))
        self.assertIs(exported["executions"][0]["attempt"]["memory_details_available"], False)
        self.assertEqual(exported["executions"][0]["disposition"]["state"], "discarded")
        self.assertEqual(exported["logical_executions"][str(wide)]["callback_id"], str(wide))
        self.assertIs(exported["dropped_instructions_incomplete"], True)
        with self.assertRaisesRegex(ValueError, "dropped_instructions_incomplete"):
            viewer.normalize_trace({**trace(execution()), "dropped_instructions_incomplete": "true"}, "test")
        # A reply can still have discarded state: the observer hook is authoritative.
        reply = viewer.normalize_trace(trace(execution(outcome="reply", disposition={
            "logical_execution_id": None, "state": "discarded", "reason": "query working copy"})), "test")
        self.assertEqual(reply["executions"][0]["disposition"]["state"], "discarded")

    def test_lifecycle_rejects_lossy_ids_false_flags_and_mixed_slice_units(self):
        base = {"attempt_id": "1", "status": "aborted", "slice_count": "1", "total_round_instructions": "9",
            "slices": [], "slice_details_truncated": False, "memory_details_available": False, "instructions_available": True}
        for change in ({"attempt_id": 1.5}, {"total_round_instructions": str(1 << 128)},
                       {"memory_details_available": "false"}, {"status": "committed"},
                       {"slices": [{"slice_index": "0", "event": "finished", "instructions": "9", "instruction_kind": "cycles"}]}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                viewer.normalize_trace(trace(execution(attempt={**base, **change})), "test")

    def test_page_and_stack_origin_details_preserve_exact_coordinates(self):
        wide = (1 << 64) - 1
        profile = {"page_charges": [{"memory": "stable", "region_index": str((1 << 48) - 1), "kind": "dirty", "instructions": "80000",
                      "native_pc": str(wide), "module_offset": str((1 << 53) + 1), "origin_id": 4, "origin_evidence": "native_fault_pc"}],
                   "page_details_truncated": True, "stack_details_truncated": False,
                   "module_origin_map_truncated": True, "module_origin_map_unavailable": False,
                   "stacks": [{"stack_id": 0, "truncated": True, "frames": [{"instrumented_function_index": 9, "function_index": 7,
                       "origin_id": 4, "module_offset": str((1 << 53) + 1), "body_offset": "4", "operator_ordinal": 2, "synthetic_kind": None}]}],
                   "stack_charges": [{"stack_id": 0, "origin_id": 4, "category": "static_prepaid", "api": None,
                                      "events": str(wide), "instructions": str(wide), "origin_evidence": "block"}]}
        data = trace(execution(instruction_profile=profile))
        normalized = viewer.normalize_trace(data, "test")
        exported = viewer.json_safe_integers(normalized)["executions"][0]["instruction_profile"]
        self.assertEqual(exported["page_charges"][0]["native_pc"], str(wide))
        self.assertEqual(exported["stacks"][0]["frames"][0]["module_offset"], str((1 << 53) + 1))
        self.assertEqual(exported["stack_charges"][0]["events"], str(wide))
        self.assertIs(exported["page_details_truncated"], True)
        self.assertIs(exported["stack_details_truncated"], False)
        self.assertIs(exported["module_origin_map_truncated"], True)
        self.assertIs(exported["module_origin_map_unavailable"], False)
        with tempfile.TemporaryDirectory() as directory:
            source, output = Path(directory, "trace.json"), Path(directory, "trace.html")
            source.write_text(json.dumps(viewer.json_safe_integers(data)), encoding="utf-8")
            args = argparse.Namespace(traces=[source], name=None, title=None, output=output)
            with contextlib.redirect_stdout(io.StringIO()):
                viewer.cmd_html(args)
            embedded = output.read_text().split('<script type="application/json" id="trace-data">', 1)[1].split('</script>', 1)[0]
            self.assertEqual(json.loads(embedded)["traces"][0]["executions"][0]["instruction_profile"], exported)

    def test_page_and_stack_details_reject_lossy_coordinates_or_false_flags(self):
        cases = [{"page_charges": [{"memory": "heap", "kind": "access", "region_index": "0", "instructions": "1", "native_pc": 1.5, "origin_evidence": "unavailable"}]},
                 {"page_details_truncated": "true"}, {"stack_details_truncated": 1},
                 {"module_origin_map_truncated": "true"}, {"module_origin_map_unavailable": 1},
                 {"stacks": [{"stack_id": 1 << 32, "frames": []}]},
                 {"stacks": [{"stack_id": 0, "frames": [{"instrumented_function_index": 1, "body_offset": "-1"}]}]}]
        for profile in cases:
            with self.subTest(profile=profile), self.assertRaises(ValueError):
                viewer.normalize_trace(trace(execution(instruction_profile=profile)), "test")

    def test_host_recording_gate_is_independent_of_memory_detail_retention(self):
        for recording in (True, False):
            with self.subTest(recording=recording), tempfile.TemporaryDirectory() as directory:
                data = {**trace(execution()), "runtime_costs_recording": recording, "truncated": True}
                path = Path(directory, "trace.json")
                path.write_text(json.dumps(data), encoding="utf-8")
                loaded = viewer.load_traces([path])[0]
                self.assertIs(viewer.json_safe_integers(loaded)["runtime_costs_recording"], recording)
                self.assertIs(loaded["truncated"], True)
        with self.assertRaisesRegex(ValueError, "runtime_costs_recording"):
            viewer.normalize_trace({**trace(execution()), "runtime_costs_recording": "true"}, "test")

    def test_runtime_total_completeness_flags_are_preserved_independently(self):
        for canister, subnet in ((True, False), (False, True), (True, True), (False, False)):
            with self.subTest(canister=canister, subnet=subnet), tempfile.TemporaryDirectory() as directory:
                data = {**trace(execution()), "runtime_cost_totals_incomplete": canister,
                        "subnet_runtime_cost_totals_incomplete": subnet, "runtime_costs_truncated": True}
                path = Path(directory, "trace.json")
                path.write_text(json.dumps(data), encoding="utf-8")
                loaded = viewer.load_traces([path])[0]
                exported = viewer.json_safe_integers(loaded)
                self.assertIs(exported["runtime_cost_totals_incomplete"], canister)
                self.assertIs(exported["subnet_runtime_cost_totals_incomplete"], subnet)
        for key in ("runtime_cost_totals_incomplete", "subnet_runtime_cost_totals_incomplete"):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                viewer.normalize_trace({**trace(execution()), key: "true"}, "test")

    def test_runtime_costs_keep_u128_units_refunds_and_subnet_scope(self):
        wide = (1 << 128) - 1
        data = trace(execution())
        data.update(runtime_costs=[{"sequence_number": "5", "rule_id": "execution_cycles", "unit": "cycles", "kind": "prepayment", "amount": str(wide), "nominal_cycles": str(wide)},
                                   {"sequence_number": "6", "rule_id": "execution_cycles", "unit": "cycles", "kind": "refund", "amount": "40"}],
                    subnet_runtime_costs=[{"sequence_number": "7", "rule_id": "scheduler_round", "unit": "round_instructions", "kind": "debit", "amount": "12000"}],
                    runtime_cost_totals=[{"rule_id": "execution_cycles", "unit": "cycles", "kind": "prepayment", "events": "1", "amount": str(wide), "nominal_cycles": str(wide)}],
                    last_runtime_cost_sequence_number="6", runtime_costs_truncated=True)
        normalized = viewer.normalize_trace(data, "test")
        self.assertEqual(normalized["runtime_costs"][0]["amount"], wide)
        self.assertEqual(normalized["runtime_costs"][1]["kind"], "refund")
        self.assertEqual(normalized["subnet_runtime_costs"][0]["unit"], "round_instructions")
        self.assertEqual(viewer.json_safe_integers(normalized)["runtime_cost_totals"][0]["amount"], str(wide))

    def test_runtime_costs_reject_lossy_amounts_and_mixed_or_unknown_units(self):
        for changes in ({"amount": 1.5}, {"amount": str(1 << 128)}, {"amount": "-1"}, {"unit": "combined_instructions"}, {"kind": "burn_and_reserve"}):
            event = {"sequence_number": "0", "rule_id": "cost", "unit": "cycles", "kind": "debit", "amount": "1", **changes}
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                viewer.normalize_trace({**trace(execution()), "runtime_costs": [event]}, "test")

    def test_decimal_strings_keep_full_u64_precision(self):
        wide = (1 << 64) - 1
        data = trace(execution(instructions=str(wide), sequence_number=str(wide), call_context_id=str(wide)))
        normalized = viewer.normalize_trace(data, "test")
        self.assertEqual(normalized["executions"][0]["instructions"], wide)
        exported = viewer.json_safe_integers(normalized)
        self.assertEqual(exported["executions"][0]["instructions"], str(wide))
        self.assertIsInstance(exported["executions"][0]["wasm_memory_size"], int)
        self.assertIs(viewer.json_safe_integers(True), True)

    def test_loader_accepts_wrapped_decimal_page_ranges(self):
        data = {"traces": [trace(execution(accessed_pages=[["1", "4"]], dirty_pages=[["2", "3"]]))]}
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            path.write_text(json.dumps(data), encoding="utf-8")
            loaded = viewer.load_traces([path])
        self.assertEqual(loaded[0]["executions"][0]["accessed_pages"], [[1, 4]])

    def test_module_dictionary_is_preserved_by_loading_and_export(self):
        modules = {"a" * 64: {"blocks": [{"weight": str((1 << 64) - 1)}],
                               "executions": {"metadata": "not a nested trace"}, "truncated": False}}
        data = trace(execution())
        data["modules"] = modules
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            path.write_text(json.dumps(data), encoding="utf-8")
            loaded = viewer.load_traces([path])
        self.assertEqual(loaded[0]["modules"], modules)
        self.assertEqual(viewer.json_safe_integers(loaded)[0]["modules"], modules)

    def test_rejects_noninteger_or_out_of_range_counters(self):
        for value in (True, -1, 1.5, "1.5", "-1", 1 << 64):
            with self.subTest(value=value), self.assertRaises(ValueError):
                viewer.normalize_trace(trace(execution(instructions=value)), "test")

    def test_rejects_invalid_page_ranges(self):
        for ranges in ([[3, 2]], [[1, 1]], [[1, 4], [3, 6]], [[4, 6], [1, 3]], [[1]], [[0, 1 << 49]]):
            with self.subTest(ranges=ranges), self.assertRaises(ValueError):
                viewer.normalize_trace(trace(execution(accessed_pages=ranges, dirty_pages=[])), "test")

    def test_dirty_pages_must_be_accessed(self):
        for dirty in ([[0, 2]], [[3, 5]]):
            with self.subTest(dirty=dirty), self.assertRaisesRegex(ValueError, "subset"):
                viewer.normalize_trace(trace(execution(dirty_pages=dirty)), "test")

    def test_dirty_range_can_span_adjacent_accessed_ranges(self):
        data = trace(execution(accessed_pages=[[1, 3], [3, 6]], dirty_pages=[[2, 5]]))
        viewer.normalize_trace(data, "test")
        self.assertEqual(viewer.page_count(data["executions"][0], "dirty_pages"), 3)

    def test_untracked_dirty_pages_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "writes are not tracked"):
            viewer.normalize_trace(trace(execution(dirty_pages_tracked=False)), "test")

    def test_malformed_execution_has_a_useful_error(self):
        for malformed in (None, [], {"function": None}):
            with self.subTest(malformed=malformed), self.assertRaisesRegex(ValueError, "execution 1"):
                viewer.normalize_trace(trace(malformed), "test")

    def test_sequence_filters_are_exact_above_javascript_precision(self):
        first = (1 << 53) + 3
        data = trace(execution(sequence_number=first), execution(sequence_number=first + 1))
        args = argparse.Namespace(function=None, api=None, from_seq=first + 1, to_seq=first + 1)
        self.assertEqual([e["sequence_number"] for e, _ in viewer.select_executions(data, args)], [first + 1])


class ExportTests(unittest.TestCase):
    def test_fetch_guards_independent_runtime_cost_cursor(self):
        data = trace(execution())
        data.update(runtime_costs=[{"sequence_number": "22", "rule_id": "cost", "unit": "cycles", "kind": "debit", "amount": str((1 << 128) - 1)}],
                    last_runtime_cost_sequence_number="22")
        pic = mock.Mock()
        pic.canister_call.return_value = data
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=path, clear=True)
            with mock.patch.object(viewer, "PocketIc", return_value=pic), contextlib.redirect_stdout(io.StringIO()):
                viewer.cmd_fetch(args)
            self.assertEqual(json.loads(path.read_text())["runtime_costs"][0]["amount"], str((1 << 128) - 1))
        self.assertEqual(pic.canister_call.call_args.kwargs["expected_last_runtime_cost_sequence_number"], "22")

    def test_fetch_keeps_export_when_runtime_snapshot_cursor_is_missing(self):
        data = {**trace(execution()), "runtime_costs": []}
        del data["last_runtime_cost_sequence_number"]
        pic = mock.Mock()
        pic.canister_call.return_value = data
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=path, clear=True)
            with mock.patch.object(viewer, "PocketIc", return_value=pic), self.assertRaisesRegex(viewer.PocketIcError, "runtime-cost snapshot cursor"):
                viewer.cmd_fetch(args)
            self.assertTrue(path.exists())
        pic.canister_call.assert_called_once_with("read/get_memory_access_trace", "aaaaa-aa")

    def test_failed_atomic_replace_keeps_existing_export(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            path.write_text("previous", encoding="utf-8")
            with mock.patch.object(viewer.os, "replace", side_effect=OSError("disk error")):
                with self.assertRaises(OSError):
                    viewer.atomic_write(path, "replacement")
            self.assertEqual(path.read_text(encoding="utf-8"), "previous")
            self.assertEqual(list(Path(directory).iterdir()), [path])

    def test_fetch_does_not_clear_when_export_fails(self):
        pic = mock.Mock()
        pic.canister_call.return_value = trace(execution())
        args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output="trace.json", clear=True)
        with mock.patch.object(viewer, "PocketIc", return_value=pic), mock.patch.object(viewer, "atomic_write", side_effect=OSError("full")):
            with self.assertRaises(OSError):
                viewer.cmd_fetch(args)
        pic.canister_call.assert_called_once_with("read/get_memory_access_trace", "aaaaa-aa")

    def test_fetch_persists_exact_export_before_clear(self):
        wide = (1 << 64) - 1
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=path, clear=True)

            def call(endpoint, canister, **fields):
                if endpoint == "read/get_memory_access_trace":
                    return trace(execution(instructions=wide))
                self.assertEqual(endpoint, "update/clear_memory_access_trace")
                self.assertEqual(fields, {"expected_server_generation": "server-old", "expected_trace_generation": "3", "expected_last_sequence_number": "0", "expected_last_runtime_cost_sequence_number": None})
                self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["executions"][0]["instructions"], str(wide))

            pic = mock.Mock()
            pic.canister_call.side_effect = call
            with mock.patch.object(viewer, "PocketIc", return_value=pic), contextlib.redirect_stdout(io.StringIO()):
                viewer.cmd_fetch(args)
            self.assertEqual(pic.canister_call.call_count, 2)

    def test_older_server_export_is_retained_without_an_unsafe_clear(self):
        data = trace(execution())
        del data["trace_generation"]
        pic = mock.Mock()
        pic.canister_call.return_value = data
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=path, clear=True)
            with mock.patch.object(viewer, "PocketIc", return_value=pic), self.assertRaisesRegex(viewer.PocketIcError, "cannot safely clear"):
                viewer.cmd_fetch(args)
            self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["executions"][0]["instructions"], 123)
        pic.canister_call.assert_called_once_with("read/get_memory_access_trace", "aaaaa-aa")

    def test_missing_server_identity_keeps_export_and_refuses_clear(self):
        for identity in (None, "", "   ", 12):
            with self.subTest(identity=identity), tempfile.TemporaryDirectory() as directory:
                data = trace(execution())
                if identity is None:
                    del data["server_generation"]
                else:
                    data["server_generation"] = identity
                path = Path(directory, "trace.json")
                args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=path, clear=True)
                pic = mock.Mock()
                pic.canister_call.return_value = data
                with mock.patch.object(viewer, "PocketIc", return_value=pic), self.assertRaisesRegex(viewer.PocketIcError, "cannot safely clear"):
                    viewer.cmd_fetch(args)
                self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["executions"][0]["instructions"], 123)
                pic.canister_call.assert_called_once_with("read/get_memory_access_trace", "aaaaa-aa")

    def test_restarted_server_with_repeated_numbers_cannot_clear_new_trace(self):
        # A restarted process may have the same instance, trace generation and
        # sequence. Its different server identity must still reject the clear.
        data = trace(execution())
        pic = viewer.PocketIc("http://unused", 0)
        requests = []

        def request(method, url, body):
            requests.append(body)
            if url.endswith("read/get_memory_access_trace"):
                return 200, json.dumps(data).encode()
            self.assertEqual(body["expected_trace_generation"], "3")
            self.assertEqual(body["expected_last_sequence_number"], "0")
            self.assertEqual(body["expected_server_generation"], "server-old")
            return 409, b'{"message":"MemoryAccessTraceChanged: server generation changed"}'

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "trace.json")
            args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=path, clear=True)
            with mock.patch.object(viewer, "PocketIc", return_value=pic), mock.patch.object(pic, "_http", side_effect=request), \
                    self.assertRaisesRegex(viewer.PocketIcError, "server generation changed"):
                viewer.cmd_fetch(args)
            self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["server_generation"], "server-old")
        self.assertEqual(len(requests), 2)

    def test_empty_snapshot_has_an_explicit_null_last_sequence(self):
        pic = mock.Mock()
        pic.canister_call.return_value = trace()
        args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output="unused", clear=True)
        with mock.patch.object(viewer, "PocketIc", return_value=pic), mock.patch.object(viewer, "atomic_write"), contextlib.redirect_stdout(io.StringIO()):
            viewer.cmd_fetch(args)
        pic.canister_call.assert_called_with("update/clear_memory_access_trace", "aaaaa-aa",
                                             expected_server_generation="server-old", expected_trace_generation="3", expected_last_sequence_number=None, expected_last_runtime_cost_sequence_number=None)

    def test_html_escapes_data_and_preserves_wide_integers(self):
        with tempfile.TemporaryDirectory() as directory:
            source, output = Path(directory, "trace.json"), Path(directory, "report.html")
            source.write_text(json.dumps(trace(execution(function="</script><script>alert(1)</script>", instructions=(1 << 64) - 1))), encoding="utf-8")
            args = argparse.Namespace(traces=[source], name=None, title="<safe & title>", output=output)
            with contextlib.redirect_stdout(io.StringIO()):
                viewer.cmd_html(args)
            html = output.read_text(encoding="utf-8")
            marker = '<script type="application/json" id="trace-data">'
            embedded = html.split(marker, 1)[1].split("</script>", 1)[0]
            self.assertNotIn("</script>", embedded)
            self.assertEqual(json.loads(embedded)["traces"][0]["executions"][0]["instructions"], str((1 << 64) - 1))
            self.assertIn("<title>&lt;safe &amp; title></title>", html)

    def test_charge_rules_and_profile_counts_survive_fetch_load_and_html(self):
        wide = (1 << 64) - 1
        for value in (wide, str(wide)):
            with self.subTest(value_type=type(value).__name__), tempfile.TemporaryDirectory() as directory:
                rules = [{"rule_id": "wasm.static", "events": value, "instructions": value}]
                data = trace(execution(instruction_profile={"version": 1, "rules": rules}))
                data["charge_rules"] = {
                    "wasm.static": {"label": "Prepaid Wasm block", "unit_instructions": value,
                                    "description": "Exact charge weights </script> & explanations"}}
                original = json.dumps(data)
                exported, report = Path(directory, "trace.json"), Path(directory, "report.html")
                fetch_args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", output=exported, clear=False)
                pic = mock.Mock()
                pic.canister_call.return_value = data
                with mock.patch.object(viewer, "PocketIc", return_value=pic), contextlib.redirect_stdout(io.StringIO()):
                    viewer.cmd_fetch(fetch_args)
                # New metadata and nested profile dictionaries remain opaque
                # to the loader; their exact counters survive every export.
                self.assertEqual(json.dumps(data), original)
                loaded = viewer.load_traces([exported])[0]
                expected_rules = [{"rule_id": "wasm.static", "events": str(wide), "instructions": str(wide)}]
                self.assertEqual(loaded["executions"][0]["instruction_profile"]["rules"], expected_rules)
                self.assertEqual(loaded["charge_rules"]["wasm.static"]["unit_instructions"], str(wide))
                html_args = argparse.Namespace(traces=[exported], name=None, title=None, output=report)
                with contextlib.redirect_stdout(io.StringIO()):
                    viewer.cmd_html(html_args)
                html = report.read_text(encoding="utf-8")
                marker = '<script type="application/json" id="trace-data">'
                embedded = json.loads(html.split(marker, 1)[1].split("</script>", 1)[0])["traces"][0]
                self.assertEqual(embedded["charge_rules"], loaded["charge_rules"])
                self.assertEqual(embedded["executions"][0]["instruction_profile"]["rules"], expected_rules)


class HttpTests(unittest.TestCase):
    def test_changed_snapshot_conflict_is_not_retried(self):
        pic = viewer.PocketIc("http://unused", 0)
        payload = json.dumps({"message": "MemoryAccessTraceChanged"}).encode()
        with mock.patch.object(pic, "_http", return_value=(409, payload)) as request, self.assertRaisesRegex(viewer.PocketIcError, "MemoryAccessTraceChanged"):
            pic.post("update/clear_memory_access_trace", {})
        request.assert_called_once()

    def test_busy_conflict_is_retried(self):
        pic = viewer.PocketIc("http://unused", 0)
        with mock.patch.object(pic, "_http", side_effect=[(409, b'{"state_label":"state","op_id":"operation"}'), (200, b"null")]) as request, \
                mock.patch.object(viewer.time, "sleep"):
            self.assertIsNone(pic.post("read/get_memory_access_trace", {}))
        self.assertEqual(request.call_count, 2)


class MemorySnapshotTests(unittest.TestCase):
    AFTER = "22222222-2222-4222-8222-222222222222"
    BEFORE = "11111111-1111-4111-8111-111111111111"
    PNG = b"\x89PNG\r\n\x1a\nserver-rendered-image"

    def image_options(self, output_path, **changes):
        options = dict(viewer="http://127.0.0.1:8090/", snapshot_id=self.AFTER,
                       memory="heap", start_page="0", page_count="1", compare_to=None, output=output_path)
        return argparse.Namespace(**{**options, **changes})

    def test_capture_uses_server_instance_route_principal_and_label(self):
        metadata = {"snapshot_id": self.AFTER, "heap_pages": str((1 << 64) - 1), "label": "after install"}
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "capture.json")
            with mock.patch.object(viewer.PocketIc, "_http", return_value=(200, json.dumps(metadata).encode())) as request, \
                    contextlib.redirect_stdout(io.StringIO()):
                viewer.main(["snapshot", "--server", "http://127.0.0.1:8080/", "--instance-id", "7",
                             "--canister-id", "aaaaa-aa", "--label", "after install", "-o", str(output)])
            self.assertEqual(json.loads(output.read_text()), metadata)
            request.assert_called_once_with("POST", "http://127.0.0.1:8080/instances/7/read/capture_memory_snapshot",
                                            {"canister_id": "", "label": "after install"})

    def test_capture_error_or_invalid_metadata_preserves_previous_file(self):
        for response in ((422, b'{"message":"snapshot budget exhausted"}'),
                         (200, b'{"heap_pages":"1"}'), (200, b'{"snapshot_id":"../invalid"}')):
            with self.subTest(response=response), tempfile.TemporaryDirectory() as directory:
                output = Path(directory, "capture.json")
                output.write_text("previous")
                args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", label=None, output=output)
                with mock.patch.object(viewer.PocketIc, "_http", return_value=response), self.assertRaises((viewer.PocketIcError, ValueError)):
                    viewer.cmd_snapshot(args)
                self.assertEqual(output.read_text(), "previous")

    def test_capture_reports_retained_id_when_metadata_write_fails(self):
        args = argparse.Namespace(server="http://unused", instance=0, canister="aaaaa-aa", label=None, output="capture.json")
        with mock.patch.object(viewer.PocketIc, "_http", return_value=(200, json.dumps({"snapshot_id": self.AFTER}).encode())), \
                mock.patch.object(viewer, "atomic_write", side_effect=OSError("disk full")), \
                self.assertRaisesRegex(viewer.PocketIcError, self.AFTER):
            viewer.cmd_snapshot(args)

    def test_image_exact_decimal_queries_png_and_json_sidecar(self):
        start = str((1 << 53) + 1)
        summary = {"snapshot_id": self.AFTER, "start_page": start, "page_count": "16", "changed_bytes": str((1 << 64) - 1)}
        query = f"memory=stable&selection=range&page_count=16&start_page={start}&compare_to={self.BEFORE}"
        base = f"http://127.0.0.1:8090/api/memory-snapshots/{self.AFTER}"
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "stable.png")
            args = self.image_options(output, memory="stable", start_page=start, page_count="16", compare_to=self.BEFORE)
            with mock.patch.object(viewer.PocketIc, "_http", side_effect=[(200, json.dumps(summary).encode()), (200, self.PNG)]) as request, \
                    contextlib.redirect_stdout(io.StringIO()):
                viewer.cmd_image(args)
            self.assertEqual(request.call_args_list, [mock.call("GET", base + "?" + query), mock.call("GET", base + "/image.png?" + query)])
            self.assertEqual(output.read_bytes(), self.PNG)
            self.assertEqual(json.loads(output.with_suffix(".json").read_text()), summary)
            self.assertEqual(sorted(item.name for item in Path(directory).iterdir()), ["stable.json", "stable.png"])

    def test_image_command_defaults_use_all_touched_heap_and_stable_pages(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "memory.png")
            with mock.patch.object(viewer.PocketIc, "_http", side_effect=[(200, b'{}'), (200, self.PNG)]) as request, \
                    contextlib.redirect_stdout(io.StringIO()):
                viewer.main(["image", "--viewer", "http://127.0.0.1:8090", "--snapshot-id", self.AFTER, "--compare-to", self.BEFORE, "-o", str(output)])
            self.assertTrue(request.call_args_list[0].args[1].endswith(f"?memory=both&selection=touched&compare_to={self.BEFORE}"))

    def test_read_image_requests_same_selection_and_read_view(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "reads.png")
            with mock.patch.object(viewer.PocketIc, "_http", side_effect=[(200, b'{}'), (200, self.PNG)]) as request, \
                    contextlib.redirect_stdout(io.StringIO()):
                viewer.main(["image", "--viewer", "http://127.0.0.1:8090", "--snapshot-id", self.AFTER,
                             "--compare-to", self.BEFORE, "--view", "reads", "-o", str(output)])
            self.assertTrue(request.call_args_list[0].args[1].endswith(
                f"?memory=both&selection=touched&view=reads&compare_to={self.BEFORE}"))
            self.assertEqual(output.read_bytes(), self.PNG)
            self.assertTrue(output.with_suffix(".json").is_file())

    def test_start_read_mask_is_explicit_bounded_request(self):
        with mock.patch.object(viewer.PocketIc, "canister_call") as request, \
                contextlib.redirect_stdout(io.StringIO()):
            viewer.main(["start", "--server", "http://127.0.0.1:8080", "--canister", "aaaaa-aa",
                         "--read-mask", "--max-executions", "1"])
        request.assert_called_once_with("update/start_instruction_profiling", "aaaaa-aa",
                                        max_executions=1, read_mask=True, write_mask=False)
        with mock.patch.object(viewer.PocketIc, "canister_call") as request, self.assertRaises(SystemExit):
            viewer.main(["start", "--server", "http://127.0.0.1:8080", "--canister", "aaaaa-aa",
                         "--read-mask", "--max-executions", "0"])
        request.assert_not_called()

    def test_write_mask_start_and_image_selection(self):
        with mock.patch.object(viewer.PocketIc, "canister_call") as request, \
                contextlib.redirect_stdout(io.StringIO()):
            viewer.main(["start", "--server", "http://127.0.0.1:8080", "--canister", "aaaaa-aa",
                         "--write-mask", "--max-executions", "1"])
        request.assert_called_once_with("update/start_instruction_profiling", "aaaaa-aa",
                                        max_executions=1, read_mask=False, write_mask=True)
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "writes.png")
            with mock.patch.object(viewer.PocketIc, "_http", side_effect=[(200, b'{}'), (200, self.PNG)]) as request, \
                    contextlib.redirect_stdout(io.StringIO()):
                viewer.main(["image", "--viewer", "http://127.0.0.1:8090", "--snapshot-id", self.AFTER,
                             "--compare-to", self.BEFORE, "--view", "writes", "-o", str(output)])
            self.assertTrue(request.call_args_list[0].args[1].endswith(
                f"?memory=both&selection=touched&view=writes&compare_to={self.BEFORE}"))
            self.assertEqual(output.read_bytes(), self.PNG)

    def test_failed_download_or_invalid_png_keeps_existing_exports(self):
        for responses in ([(410, b'{"error":"snapshot expired"}')],
                          [(200, b'{}'), (404, b'{"error":"comparison snapshot not found"}')],
                          [(200, b'{}'), (200, b'<html>error</html>')],
                          [(200, b'[]')], [(200, b'{"invalid":NaN}'), (200, self.PNG)]):
            with self.subTest(responses=responses), tempfile.TemporaryDirectory() as directory:
                output = Path(directory, "memory.png")
                output.write_bytes(b"old image")
                sidecar = output.with_suffix(".json")
                sidecar.write_text("old metadata")
                with mock.patch.object(viewer.PocketIc, "_http", side_effect=responses), self.assertRaises((viewer.PocketIcError, ValueError)):
                    viewer.cmd_image(self.image_options(output))
                self.assertEqual(output.read_bytes(), b"old image")
                self.assertEqual(sidecar.read_text(), "old metadata")

    def test_invalid_image_window_and_identity_fail_before_request(self):
        for changes in ({"page_count": "0"}, {"page_count": "257"}, {"start_page": "1.5"}, {"start_page": "-1"},
                        {"start_page": str(1 << 64)}, {"start_page": str((1 << 64) - 1)}, {"start_page": 1.5},
                        {"snapshot_id": "../wrong"}, {"compare_to": "invalid"}, {"viewer": "file:///tmp"}, {"output": "image.json"}):
            with self.subTest(changes=changes), mock.patch.object(viewer.PocketIc, "_http") as request, self.assertRaises(ValueError):
                viewer.cmd_image(self.image_options("image.png", **changes))
            request.assert_not_called()

    def test_binary_atomic_replace_failure_keeps_previous_image(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "memory.png")
            output.write_bytes(b"previous PNG")
            with mock.patch.object(viewer.os, "replace", side_effect=OSError("disk error")), self.assertRaises(OSError):
                viewer.atomic_write(output, self.PNG)
            self.assertEqual(output.read_bytes(), b"previous PNG")
            self.assertEqual(list(Path(directory).iterdir()), [output])

    def test_sidecar_replace_failure_restores_matching_previous_pair(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "memory.png")
            sidecar = output.with_suffix(".json")
            output.write_bytes(b"previous PNG")
            sidecar.write_text("previous metadata")
            replace = viewer.os.replace

            def fail_metadata_once(source, destination):
                if destination == str(sidecar) and "previous" not in Path(source).read_text(errors="replace"):
                    raise OSError("metadata replace failed")
                return replace(source, destination)

            with mock.patch.object(viewer.os, "replace", side_effect=fail_metadata_once), self.assertRaisesRegex(OSError, "metadata replace failed"):
                viewer.atomic_write_image(output, self.PNG, sidecar, '{"new":true}')
            self.assertEqual(output.read_bytes(), b"previous PNG")
            self.assertEqual(sidecar.read_text(), "previous metadata")
            self.assertEqual(sorted(item.name for item in Path(directory).iterdir()), ["memory.json", "memory.png"])

    def test_sidecar_staging_failure_leaves_both_outputs_intact(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory, "memory.png")
            sidecar = output.with_suffix(".json")
            output.write_bytes(b"previous PNG")
            sidecar.write_text("previous metadata")
            stage = viewer.stage_export

            def fail_metadata_stage(path, contents):
                if contents == "new metadata":
                    raise OSError("disk full")
                return stage(path, contents)

            with mock.patch.object(viewer, "stage_export", side_effect=fail_metadata_stage), self.assertRaisesRegex(OSError, "disk full"):
                viewer.atomic_write_image(output, self.PNG, sidecar, "new metadata")
            self.assertEqual(output.read_bytes(), b"previous PNG")
            self.assertEqual(sidecar.read_text(), "previous metadata")
            self.assertEqual(sorted(item.name for item in Path(directory).iterdir()), ["memory.json", "memory.png"])

    def test_delete_uses_viewer_route_and_does_not_retry_errors(self):
        args = argparse.Namespace(viewer="http://127.0.0.1:8090", snapshot_id=self.AFTER)
        with mock.patch.object(viewer.PocketIc, "_http", return_value=(200, b'{}')) as request, contextlib.redirect_stdout(io.StringIO()):
            viewer.cmd_snapshot_delete(args)
        request.assert_called_once_with("DELETE", f"http://127.0.0.1:8090/api/memory-snapshots/{self.AFTER}")
        with mock.patch.object(viewer.PocketIc, "_http", return_value=(404, b'{"error":"unknown snapshot"}')) as request, \
                self.assertRaisesRegex(viewer.PocketIcError, "unknown snapshot"):
            viewer.cmd_snapshot_delete(args)
        request.assert_called_once()


class VideoTests(unittest.TestCase):
    def options(self, **values):
        result = argparse.Namespace(width=640, height=360, fps=1, executions_per_frame=1, duration=None, hold=0, columns=None)
        for key, value in values.items():
            setattr(result, key, value)
        return result

    def test_invalid_render_options_fail_before_rendering(self):
        for values in ({"fps": 0}, {"executions_per_frame": -1}, {"duration": 0}, {"duration": math.inf}, {"hold": -1}, {"hold": math.nan}, {"columns": 0}, {"width": 641}, {"width": 128}):
            with self.subTest(values=values), self.assertRaises(ValueError):
                viewer.validate_video_options(self.options(**values))

    def test_heap_grid_handles_narrow_boxes_and_stays_inside_bounds(self):
        for pages, width, height in ((1, 1, 100), (100, 3, 7), (1000, 20, 10), (14, 75, 60)):
            with self.subTest(pages=pages, width=width, height=height):
                columns, scale = viewer.heap_grid(pages, width, height)
                self.assertLessEqual(columns * scale, width)
                self.assertLessEqual(math.ceil(pages / columns) * scale, height)

    @unittest.skipUnless(importlib.util.find_spec("numpy") and importlib.util.find_spec("PIL"), "optional video dependencies unavailable")
    def test_wasm64_window_does_not_allocate_the_whole_heap(self):
        import numpy as np

        page = 1 << 40
        data = trace(execution(wasm_memory_size=page + 10, accessed_pages=[[page, page + 3]], dirty_pages=[[page + 1, page + 2]]))
        process = mock.Mock(returncode=0)
        process.stdin = mock.Mock()
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory, "trace.json")
            source.write_text(json.dumps(data), encoding="utf-8")
            args = self.options(trace=source, name=None, canister=None, function=None, api=None, from_seq=None, to_seq=None,
                                theme="dark", mode="heat", pages=f"{page}:{page + 3}", output="unused.mp4")
            original_zeros, original_full = np.zeros, np.full

            def bounded_zeros(size, *values, **kwargs):
                self.assertLessEqual(size, 4)
                return original_zeros(size, *values, **kwargs)

            def bounded_full(size, *values, **kwargs):
                self.assertLessEqual(size, 6)
                return original_full(size, *values, **kwargs)

            with mock.patch.object(viewer.shutil, "which", return_value="ffmpeg"), mock.patch.object(viewer.subprocess, "Popen", return_value=process), \
                    mock.patch.object(viewer, "load_font", side_effect=lambda size, bold=False: __import__("PIL.ImageFont", fromlist=["load_default"]).load_default()), \
                    mock.patch.object(np, "zeros", side_effect=bounded_zeros), mock.patch.object(np, "full", side_effect=bounded_full), contextlib.redirect_stdout(io.StringIO()):
                viewer.cmd_video(args)
        process.stdin.write.assert_called_once()
        self.assertEqual(len(process.stdin.write.call_args.args[0]), 640 * 360 * 3)
        process.stdin.close.assert_called_once()
        process.wait.assert_called_once()


if __name__ == "__main__":
    unittest.main()
