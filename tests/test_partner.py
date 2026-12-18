"""Partner preview (§42): partner key, agreement read and usage reports.

The cloud side is a real local HTTP server on loopback that answers the §42
routes and records what reached it.
"""

import datetime as dt
import hashlib
import json
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "src"))

from leanctx_sdk import AgentMetrics, __version__  # noqa: E402
from leanctx_sdk.errors import ValidationError  # noqa: E402
from leanctx_sdk.protocol import canonical_bytes  # noqa: E402
from leanctx_sdk.preview import (  # noqa: E402
    PartnerKey,
    PartnerUsageMeter,
    parse_partner_contract,
    usage_report_body,
)

SECRET = "Q7" * 20  # 40 characters [A-Za-z0-9]
KEY_TEXT = "lcpk_k3j9x0a1b2c3d4e5_" + SECRET
KEY_ID = "k3j9x0a1b2c3d4e5"


class _Cloud:
    """Loopback server answering /v1/partner/contract and /v1/partner/usage."""

    def __init__(self):
        self.contract = {
            "schema": "leanctx.cloud.partner_contract.v1",
            "key_id": KEY_ID,
            "pricing": "usage",
            "usage_reporting": True,
        }
        self.contract_status = 200
        self.usage_status = 202
        self.usage_error = None
        self.error_reason = None
        self.ack = None
        self.redirect = False
        self.requests = []
        cloud = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _answer(self, status, body, headers=()):
                raw = json.dumps(body).encode() if body is not None else b""
                self.send_response(status)
                for name, value in headers:
                    self.send_header(name, value)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self):
                cloud.requests.append(("GET", self.path, dict(self.headers), None))
                if cloud.redirect:
                    self._answer(302, None, [("Location", "http://127.0.0.1:9/steal")])
                elif self.path == "/v1/partner/contract":
                    if cloud.contract_status == 200:
                        self._answer(200, cloud.contract)
                    else:
                        self._answer(cloud.contract_status, cloud.envelope("x"),
                                     [("Retry-After", "120")])
                else:
                    self._answer(404, {"error": "not_found"})

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length)
                cloud.requests.append(("POST", self.path, dict(self.headers), body))
                if cloud.usage_status == 409:
                    # the one flat error body (cloud API §25)
                    self._answer(409, {"error": cloud.usage_error})
                    return
                if cloud.usage_status >= 300:
                    self._answer(cloud.usage_status, cloud.envelope(cloud.usage_error))
                    return
                report = json.loads(body)
                self._answer(cloud.usage_status, cloud.ack if cloud.ack is not None else {
                    "schema": "leanctx.cloud.partner_usage_ack.v1",
                    "report_id": report["report_id"],
                })

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = "http://127.0.0.1:%d" % self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def envelope(self, code):
        """The cloud's error envelope (cloud API §0.3); the message is for people."""
        error = {"code": code, "message": "cloud text the SDK must not pass on"}
        if self.error_reason:
            error["reason"] = self.error_reason
        return {"error": error}

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def posts(self):
        return [r for r in self.requests if r[0] == "POST"]


class _Clock:
    def __init__(self, when):
        self.when = when

    def __call__(self):
        return self.when


class PartnerKeyTests(unittest.TestCase):
    def test_parse_hides_secret(self):
        key = PartnerKey.parse(KEY_TEXT)
        self.assertEqual(key.key_id, KEY_ID)
        for text in (repr(key), str(key), "%s" % key):
            self.assertNotIn(SECRET, text)
            self.assertIn(KEY_ID, text)

    def test_rejects_malformed_keys_without_echo(self):
        for bad in ("", "lcpk_short_" + SECRET, "lcpk_" + KEY_ID + "_tooshort",
                    "lcpk_K3J9X0A1B2C3D4E5_" + SECRET, "sk_" + SECRET, KEY_TEXT + "_x"):
            with self.assertRaises(ValidationError) as caught:
                PartnerKey.parse(bad)
            self.assertNotIn(SECRET, str(caught.exception))

    def test_from_env(self):
        key = PartnerKey.from_env({"LEANCTX_PARTNER_KEY": KEY_TEXT})
        self.assertEqual(key, PartnerKey.parse(KEY_TEXT))
        with self.assertRaises(ValidationError):
            PartnerKey.from_env({})


class ReportBodyTests(unittest.TestCase):
    COUNTS = {"sessions": 2, "tool_calls": 9, "original_tokens": 1000,
              "output_tokens": 200, "saved_tokens": 800, "egress_admissions": 0}

    def test_body_is_deterministic_and_content_free(self):
        a = usage_report_body(KEY_ID, "default", "2026-11-19", self.COUNTS, "1.3.0")
        b = usage_report_body(KEY_ID, "default", "2026-11-19", dict(reversed(list(self.COUNTS.items()))), "1.3.0")
        self.assertEqual(canonical_bytes(a), canonical_bytes(b))
        without = dict(a)
        del without["report_id"]
        self.assertEqual(a["report_id"], "sha256:" + hashlib.sha256(canonical_bytes(without)).hexdigest())
        self.assertEqual(sorted(a), ["counts", "key_id", "meter", "period", "report_id", "schema", "sdk"])
        self.assertNotIn(SECRET, canonical_bytes(a).decode())

    def test_body_changes_with_counts(self):
        a = usage_report_body(KEY_ID, "default", "2026-11-19", self.COUNTS, "1.3.0")
        counts = dict(self.COUNTS, tool_calls=10)
        b = usage_report_body(KEY_ID, "default", "2026-11-19", counts, "1.3.0")
        self.assertNotEqual(a["report_id"], b["report_id"])

    def test_body_rejects_unknown_or_bad_counts(self):
        for counts in (dict(self.COUNTS, prompt=1), {"sessions": 1},
                       dict(self.COUNTS, sessions=-1), dict(self.COUNTS, sessions=True)):
            with self.assertRaises(ValidationError):
                usage_report_body(KEY_ID, "default", "2026-11-19", counts, "1.3.0")
        with self.assertRaises(ValidationError):
            usage_report_body(KEY_ID, "Host/Name", "2026-11-19", self.COUNTS, "1.3.0")


class ContractTests(unittest.TestCase):
    def base(self):
        return {"schema": "leanctx.cloud.partner_contract.v1", "key_id": KEY_ID,
                "pricing": "license", "usage_reporting": False}

    def test_parses_and_ignores_new_fields(self):
        doc = dict(self.base(), seats=5)
        contract = parse_partner_contract(doc, KEY_ID)
        self.assertEqual((contract.pricing, contract.usage_reporting), ("license", False))

    def test_rejects_invalid(self):
        for change in ({"schema": "other"}, {"key_id": "aaaaaaaaaaaaaaaa"}, {"pricing": "free"},
                       {"usage_reporting": "yes"}):
            with self.assertRaises(ValidationError):
                parse_partner_contract(dict(self.base(), **change), KEY_ID)


class MeterTests(unittest.TestCase):
    def setUp(self):
        self.cloud = _Cloud()
        self.addCleanup(self.cloud.close)
        self.clock = _Clock(dt.datetime(2026, 11, 19, 23, 50, tzinfo=dt.timezone.utc))
        self.meter = PartnerUsageMeter(PartnerKey.parse(KEY_TEXT), meter="web-1",
                                       cloud_url=self.cloud.url, clock=self.clock)

    def test_cloud_url_rules(self):
        key = PartnerKey.parse(KEY_TEXT)
        for url in ("http://cloud.example", "ftp://127.0.0.1", "https://u:p@cloud.example",
                    "https://cloud.example/?a=1", "https://"):
            with self.assertRaises(ValidationError):
                PartnerUsageMeter(key, cloud_url=url)
        PartnerUsageMeter(key, cloud_url="https://cloud.example/")
        PartnerUsageMeter(key, cloud_url="http://localhost:8080")

    def test_counting_never_touches_network(self):
        self.meter.add("egress_admissions")
        self.meter.record_session(AgentMetrics(tool_calls=3, original_tokens=900,
                                               output_tokens=100, saved_tokens=800))
        self.assertEqual(self.cloud.requests, [])
        self.assertEqual(self.meter.counts(), {"2026-11-19": {
            "egress_admissions": 1, "original_tokens": 900, "output_tokens": 100,
            "saved_tokens": 800, "sessions": 1, "tool_calls": 3}})
        with self.assertRaises(ValidationError):
            self.meter.add("prompt_bytes")
        with self.assertRaises(ValidationError):
            self.meter.add("sessions", -1)

    def test_opted_in_report_sends_canonical_body_with_bearer(self):
        self.meter.add("sessions", 2)
        result = self.meter.report()
        self.assertEqual((result.state, result.periods), ("sent", ("2026-11-19",)))
        (method, path, headers, body), = self.cloud.posts()
        self.assertEqual(path, "/v1/partner/usage")
        self.assertEqual(headers["Authorization"], "Bearer " + KEY_TEXT)
        self.assertEqual(body, canonical_bytes(self.meter.report_bodies()[0]))
        sent = json.loads(body)
        self.assertEqual(sent["meter"], "web-1")
        self.assertEqual(sent["sdk"], {"language": "python", "version": __version__})
        # the current period keeps counting and is sent again cumulatively
        self.meter.add("sessions")
        self.meter.report()
        self.assertEqual(json.loads(self.cloud.posts()[1][3])["counts"]["sessions"], 3)
        # one agreement read for the meter's life
        self.assertEqual(sum(1 for r in self.cloud.requests if r[0] == "GET"), 1)

    def test_past_period_is_dropped_after_ack(self):
        self.meter.add("tool_calls", 5)
        self.clock.when = dt.datetime(2026, 11, 20, 0, 10, tzinfo=dt.timezone.utc)
        self.meter.add("tool_calls", 1)
        result = self.meter.report()
        self.assertEqual(result.periods, ("2026-11-19", "2026-11-20"))
        self.assertEqual(list(self.meter.counts()), ["2026-11-20"])

    def test_not_opted_in_sends_no_usage(self):
        self.cloud.contract = dict(self.cloud.contract, pricing="license", usage_reporting=False)
        self.meter.add("sessions")
        result = self.meter.report()
        self.assertEqual(result.state, "not_opted_in")
        self.assertEqual(self.cloud.posts(), [])
        self.assertEqual(self.meter.contract().pricing, "license")

    def test_cloud_409_not_opted_in_drops_cached_contract(self):
        self.meter.add("sessions")
        self.cloud.usage_status, self.cloud.usage_error = 409, "not_opted_in"
        self.assertEqual(self.meter.report().state, "not_opted_in")
        self.cloud.usage_status = 202
        self.assertEqual(self.meter.report().state, "sent")
        self.assertEqual(sum(1 for r in self.cloud.requests if r[0] == "GET"), 2)

    def test_nothing_to_report(self):
        self.assertEqual(self.meter.report().state, "nothing_to_report")

    def test_failures_keep_counts(self):
        self.meter.add("sessions")
        for status, state, code, retry in ((401, "rejected", "invalid_key", None),
                                           (403, "rejected", "forbidden", None),
                                           (429, "unavailable", "rate_limited", 120),
                                           (503, "unavailable", "not_configured", 120),
                                           (500, "unavailable", "unavailable", 120)):
            self.cloud.contract_status = status
            result = self.meter.report()
            self.assertEqual((result.state, result.error_code, result.retry_after_s),
                             (state, code, retry), status)
        self.assertEqual(self.cloud.posts(), [])
        self.assertEqual(self.meter.counts()["2026-11-19"]["sessions"], 1)

    def test_no_agreement_is_its_own_refusal(self):
        self.meter.add("sessions")
        self.cloud.contract_status, self.cloud.error_reason = 403, "no_agreement"
        result = self.meter.report()
        self.assertEqual((result.state, result.error_code), ("rejected", "no_agreement"))
        self.assertEqual(self.meter.counts()["2026-11-19"]["sessions"], 1)
        # the same refusal on the usage call, after the agreement ended
        self.cloud.contract_status, self.cloud.usage_status = 200, 403
        self.cloud.usage_error = "forbidden"
        result = self.meter.report()
        self.assertEqual((result.state, result.error_code), ("rejected", "no_agreement"))

    def test_invalid_report_keeps_counts(self):
        self.meter.add("sessions")
        self.cloud.usage_status, self.cloud.usage_error = 400, "invalid_report"
        result = self.meter.report()
        self.assertEqual((result.state, result.error_code), ("rejected", "invalid_report"))
        self.assertNotIn("cloud text", repr(result))
        self.assertEqual(self.meter.counts()["2026-11-19"]["sessions"], 1)

    def test_periods_beyond_the_cloud_window_are_dropped_unsent(self):
        self.clock.when = dt.datetime(2026, 10, 14, 12, 0, tzinfo=dt.timezone.utc)
        self.meter.add("sessions")  # 36 days before 2026-11-19
        self.clock.when = dt.datetime(2026, 10, 15, 12, 0, tzinfo=dt.timezone.utc)
        self.meter.add("sessions")  # exactly 35 days before: still taken
        self.clock.when = dt.datetime(2026, 11, 19, 12, 0, tzinfo=dt.timezone.utc)
        result = self.meter.report()
        self.assertEqual(result.expired, ("2026-10-14",))
        self.assertEqual(result.periods, ("2026-10-15",))
        self.assertEqual([json.loads(r[3])["period"] for r in self.cloud.posts()], ["2026-10-15"])

    def test_ack_must_name_the_report(self):
        self.meter.add("sessions")
        for ack in ({}, {"schema": "leanctx.cloud.partner_usage_ack.v1"},
                    {"schema": "other", "report_id": None},
                    {"schema": "leanctx.cloud.partner_usage_ack.v1", "report_id": "sha256:00"}):
            self.cloud.ack = ack
            result = self.meter.report()
            self.assertEqual((result.state, result.error_code), ("rejected", "invalid_ack"), ack)
        self.assertEqual(self.meter.counts()["2026-11-19"]["sessions"], 1)

    def test_invalid_contract_is_rejected(self):
        self.cloud.contract = dict(self.cloud.contract, key_id="aaaaaaaaaaaaaaaa")
        result = self.meter.report()
        self.assertEqual((result.state, result.error_code), ("rejected", "invalid_contract"))
        with self.assertRaises(ValidationError):
            self.meter.contract()

    def test_redirect_is_not_followed(self):
        self.cloud.redirect = True
        result = self.meter.report()
        self.assertEqual(result.state, "unavailable")
        self.assertEqual(len(self.cloud.requests), 1)

    def test_unreachable_cloud(self):
        meter = PartnerUsageMeter(PartnerKey.parse(KEY_TEXT), cloud_url="http://127.0.0.1:9",
                                  timeout=2)
        meter.add("sessions")
        self.assertEqual(meter.report().state, "unavailable")


if __name__ == "__main__":
    unittest.main()
