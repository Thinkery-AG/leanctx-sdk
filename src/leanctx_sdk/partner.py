# SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
"""Preview: partner key and content-free usage reporting (contract §42).

A partner embeds the SDK under a signed Thinkery agreement, priced either as a
licence or by usage. The cloud issues the partner a key (``lcpk_<id>_<secret>``).
A ``PartnerUsageMeter`` counts usage in memory per UTC day and, only when the
host calls ``report()`` and only when the partner's agreement opts in, sends the
cumulative counts. Reports carry counts only: no paths, prompts, arguments,
results, host names or timestamps. The report body is canonical JSON and its
``report_id`` is the SHA-256 of that body, so equal counts give equal bytes.

Nothing is sent in the background, nothing is written to disk, and the key's
secret never appears in ``repr``, ``str``, errors or report bodies.
"""

import datetime as _dt
import hashlib
import hmac
import ipaddress
import json
import os
import re
import threading
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Callable, Dict, List, Mapping, Optional, Tuple

from .errors import ValidationError
from .protocol import canonical_bytes

PARTNER_KEY_ENV = "LEANCTX_PARTNER_KEY"
DEFAULT_CLOUD_URL = "https://cloud.leanctx.com"
CONTRACT_SCHEMA = "leanctx.cloud.partner_contract.v1"
USAGE_SCHEMA = "leanctx.partner.usage.v1"
USAGE_ACK_SCHEMA = "leanctx.cloud.partner_usage_ack.v1"
CONTRACT_PATH = "/v1/partner/contract"
USAGE_PATH = "/v1/partner/usage"

USAGE_COUNTERS = (
    "egress_admissions",
    "original_tokens",
    "output_tokens",
    "saved_tokens",
    "sessions",
    "tool_calls",
)
PRICING_MODELS = ("license", "usage")
REPORT_STATES = ("sent", "nothing_to_report", "not_opted_in", "rejected", "unavailable")

MAX_COUNT = 2**53 - 1
MAX_RETRY_AFTER_S = 86400
# The cloud takes a period from today (UTC) back to this many days; older ones
# can no longer be reported and are dropped unsent (`PartnerReportResult.expired`).
MAX_PERIOD_AGE_DAYS = 35
MAX_RESPONSE_BYTES = 64 * 1024

_KEY_RE = re.compile(r"\Alcpk_([a-z0-9]{16})_([A-Za-z0-9]{32,128})\Z")
_KEY_ID_RE = re.compile(r"\A[a-z0-9]{16}\Z")
_METER_RE = re.compile(r"\A[a-z0-9_.-]{1,64}\Z")
_LOOPBACK_NAMES = ("localhost",)


class PartnerKey:
    """A cloud-issued partner key. Only ``key_id`` is ever shown."""

    __slots__ = ("_key_id", "_secret")

    def __init__(self, key_id: str, secret: str) -> None:
        self._key_id = key_id
        self._secret = secret

    @classmethod
    def parse(cls, text: str) -> "PartnerKey":
        if not isinstance(text, str):
            raise ValidationError("partner key must be a string")
        match = _KEY_RE.match(text.strip())
        if match is None:
            raise ValidationError("partner key is not an lcpk_ key")
        return cls(match.group(1), match.group(2))

    @classmethod
    def from_env(cls, environ: Optional[Mapping[str, str]] = None) -> "PartnerKey":
        env = os.environ if environ is None else environ
        value = env.get(PARTNER_KEY_ENV)
        if not value:
            raise ValidationError(PARTNER_KEY_ENV + " is not set")
        return cls.parse(value)

    @property
    def key_id(self) -> str:
        return self._key_id

    def _authorization(self) -> str:
        return "Bearer lcpk_" + self._key_id + "_" + self._secret

    def __repr__(self) -> str:
        return "PartnerKey(key_id=" + repr(self._key_id) + ")"

    __str__ = __repr__

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, PartnerKey):
            return NotImplemented
        return self._key_id == other._key_id and hmac.compare_digest(
            self._secret.encode("ascii"), other._secret.encode("ascii")
        )

    def __hash__(self) -> int:
        return hash(self._key_id)


@dataclass(frozen=True)
class PartnerContract:
    """The cloud's view of the partner's agreement."""

    key_id: str
    pricing: str
    usage_reporting: bool


@dataclass(frozen=True)
class PartnerReportResult:
    """Outcome of ``PartnerUsageMeter.report``."""

    state: str
    periods: Tuple[str, ...] = ()
    error_code: Optional[str] = None
    retry_after_s: Optional[int] = None
    expired: Tuple[str, ...] = ()


class _CloudFailure(Exception):
    def __init__(self, state: str, code: str, retry_after_s: Optional[int] = None) -> None:
        super().__init__(code)
        self.state = state
        self.code = code
        self.retry_after_s = retry_after_s


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):  # noqa: D401
        return None


def parse_partner_contract(value: object, key_id: str) -> PartnerContract:
    """Check a cloud agreement document; unknown extra fields are ignored."""

    if not isinstance(value, dict):
        raise ValidationError("partner contract is not an object")
    if value.get("schema") != CONTRACT_SCHEMA:
        raise ValidationError("partner contract schema is unsupported")
    if value.get("key_id") != key_id:
        raise ValidationError("partner contract names another key")
    pricing = value.get("pricing")
    if pricing not in PRICING_MODELS:
        raise ValidationError("partner contract pricing is unsupported")
    reporting = value.get("usage_reporting")
    if not isinstance(reporting, bool):
        raise ValidationError("partner contract usage_reporting is not a bool")
    return PartnerContract(key_id=key_id, pricing=pricing, usage_reporting=reporting)


def usage_report_body(
    key_id: str,
    meter: str,
    period: str,
    counts: Mapping[str, int],
    sdk_version: str,
) -> Dict[str, object]:
    """Build the deterministic §42 report document for one period."""

    if not _KEY_ID_RE.match(key_id or ""):
        raise ValidationError("key_id is invalid")
    if not isinstance(meter, str) or not _METER_RE.match(meter):
        raise ValidationError("meter must match [a-z0-9_.-]{1,64}")
    _dt.date.fromisoformat(period)
    if set(counts) != set(USAGE_COUNTERS):
        raise ValidationError("counts must name exactly the usage counters")
    for name in USAGE_COUNTERS:
        value = counts[name]
        if isinstance(value, bool) or not isinstance(value, int) or not 0 <= value <= MAX_COUNT:
            raise ValidationError("count " + name + " is out of range")
    body: Dict[str, object] = {
        "schema": USAGE_SCHEMA,
        "key_id": key_id,
        "meter": meter,
        "period": period,
        "sdk": {"language": "python", "version": sdk_version},
        "counts": {name: counts[name] for name in USAGE_COUNTERS},
    }
    body["report_id"] = "sha256:" + hashlib.sha256(canonical_bytes(body)).hexdigest()
    return body


def _check_cloud_url(url: str) -> str:
    if not isinstance(url, str):
        raise ValidationError("cloud_url must be a string")
    parts = urllib.parse.urlsplit(url)
    if parts.username or parts.password or parts.query or parts.fragment:
        raise ValidationError("cloud_url must not carry user info, query or fragment")
    host = parts.hostname or ""
    if not host:
        raise ValidationError("cloud_url has no host")
    if parts.scheme == "https":
        pass
    elif parts.scheme == "http":
        if not _is_loopback(host):
            raise ValidationError("cloud_url must use https (http only for loopback)")
    else:
        raise ValidationError("cloud_url must use https")
    return urllib.parse.urlunsplit((parts.scheme, parts.netloc, parts.path.rstrip("/"), "", ""))


def _is_loopback(host: str) -> bool:
    if host.lower() in _LOOPBACK_NAMES:
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def _utc_now() -> _dt.datetime:
    return _dt.datetime.now(_dt.timezone.utc)


class PartnerUsageMeter:
    """Counts usage per UTC day and reports it when the agreement opts in.

    Thread-safe. ``add`` and ``record_session`` never touch the network; only
    ``contract`` and ``report`` do, and only when the host calls them.
    """

    def __init__(
        self,
        key: PartnerKey,
        *,
        meter: str = "default",
        cloud_url: str = DEFAULT_CLOUD_URL,
        timeout: float = 10.0,
        clock: Optional[Callable[[], _dt.datetime]] = None,
    ) -> None:
        if not isinstance(key, PartnerKey):
            raise ValidationError("key must be a PartnerKey")
        if not isinstance(meter, str) or not _METER_RE.match(meter):
            raise ValidationError("meter must match [a-z0-9_.-]{1,64}")
        if not isinstance(timeout, (int, float)) or isinstance(timeout, bool) or timeout <= 0:
            raise ValidationError("timeout must be positive")
        self._key = key
        self._meter = meter
        self._base = _check_cloud_url(cloud_url)
        self._timeout = float(timeout)
        self._clock = clock or _utc_now
        self._lock = threading.Lock()
        self._periods: Dict[str, Dict[str, int]] = {}
        self._contract: Optional[PartnerContract] = None
        self._opener = urllib.request.build_opener(_NoRedirect())

    @property
    def key_id(self) -> str:
        return self._key.key_id

    @property
    def meter(self) -> str:
        return self._meter

    def _period(self) -> str:
        now = self._clock()
        if now.tzinfo is None:
            raise ValidationError("clock must return an aware datetime")
        return now.astimezone(_dt.timezone.utc).date().isoformat()

    def add(self, counter: str, amount: int = 1) -> None:
        if counter not in USAGE_COUNTERS:
            raise ValidationError("unknown usage counter: " + str(counter))
        if isinstance(amount, bool) or not isinstance(amount, int) or amount < 0:
            raise ValidationError("amount must be a non-negative integer")
        period = self._period()
        with self._lock:
            counts = self._periods.setdefault(period, dict.fromkeys(USAGE_COUNTERS, 0))
            counts[counter] = min(MAX_COUNT, counts[counter] + amount)

    def record_session(self, metrics: object) -> None:
        """Count one finished agent session from its ``AgentMetrics``."""

        values = {}
        for name in ("tool_calls", "original_tokens", "output_tokens", "saved_tokens"):
            value = getattr(metrics, name, None)
            if isinstance(value, bool) or not isinstance(value, int) or value < 0:
                raise ValidationError("metrics must be AgentMetrics")
            values[name] = value
        values["sessions"] = 1
        period = self._period()
        # One lock and one period: a concurrent report() never sees half a session.
        with self._lock:
            counts = self._periods.setdefault(period, dict.fromkeys(USAGE_COUNTERS, 0))
            for name, value in values.items():
                counts[name] = min(MAX_COUNT, counts[name] + value)

    def counts(self) -> Dict[str, Dict[str, int]]:
        """Pending counts per period, oldest first (a copy)."""

        with self._lock:
            return {period: dict(self._periods[period]) for period in sorted(self._periods)}

    def report_bodies(self) -> List[Dict[str, object]]:
        """The report documents ``report()`` would send, oldest period first."""

        from . import __version__

        return [
            usage_report_body(self._key.key_id, self._meter, period, counts, __version__)
            for period, counts in self.counts().items()
        ]

    def contract(self, *, refresh: bool = False) -> PartnerContract:
        """Read the agreement (cached). Raises ``ValidationError`` on failure."""

        try:
            return self._load_contract(refresh)
        except _CloudFailure as failure:
            raise ValidationError("partner contract read failed: " + failure.code) from None

    def _load_contract(self, refresh: bool) -> PartnerContract:
        with self._lock:
            cached = self._contract
        if cached is not None and not refresh:
            return cached
        document = self._request("GET", CONTRACT_PATH, None)
        try:
            contract = parse_partner_contract(document, self._key.key_id)
        except ValidationError:
            raise _CloudFailure("rejected", "invalid_contract") from None
        with self._lock:
            self._contract = contract
        return contract

    def report(self) -> PartnerReportResult:
        """Send every pending period when the agreement opts in."""

        try:
            contract = self._load_contract(False)
        except _CloudFailure as failure:
            return PartnerReportResult(failure.state, (), failure.code, failure.retry_after_s)
        if not contract.usage_reporting:
            return PartnerReportResult("not_opted_in")
        current = self._period()
        oldest = (_dt.date.fromisoformat(current) - _dt.timedelta(days=MAX_PERIOD_AGE_DAYS)).isoformat()
        with self._lock:
            expired = tuple(sorted(p for p in self._periods if p < oldest))
            for period in expired:
                del self._periods[period]
        sent: List[str] = []
        for body in self.report_bodies():
            period = str(body["period"])
            try:
                ack = self._request("POST", USAGE_PATH, canonical_bytes(body))
            except _CloudFailure as failure:
                if failure.code == "not_opted_in":
                    with self._lock:
                        self._contract = None
                return PartnerReportResult(
                    failure.state, tuple(sent), failure.code, failure.retry_after_s, expired
                )
            if not (
                isinstance(ack, dict)
                and ack.get("schema") == USAGE_ACK_SCHEMA
                and ack.get("report_id") == body["report_id"]
            ):
                return PartnerReportResult("rejected", tuple(sent), "invalid_ack", None, expired)
            sent.append(period)
            if period < current:
                with self._lock:
                    if self._periods.get(period) == body["counts"]:
                        del self._periods[period]
        if not sent:
            return PartnerReportResult("nothing_to_report", expired=expired)
        return PartnerReportResult("sent", tuple(sent), expired=expired)

    def _request(self, method: str, path: str, data: Optional[bytes]) -> object:
        headers = {
            "Authorization": self._key._authorization(),
            "Accept": "application/json",
        }
        if data is not None:
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(self._base + path, data=data, headers=headers, method=method)
        try:
            with self._opener.open(request, timeout=self._timeout) as response:
                raw = response.read(MAX_RESPONSE_BYTES + 1)
        except urllib.error.HTTPError as error:
            raise _failure_for(error.code, *_read_error(error), error.headers) from None
        except (urllib.error.URLError, OSError, ValueError):
            raise _CloudFailure("unavailable", "unavailable") from None
        if len(raw) > MAX_RESPONSE_BYTES:
            raise _CloudFailure("unavailable", "unavailable")
        if not raw.strip():
            return None
        try:
            return json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, ValueError):
            if path == CONTRACT_PATH:
                raise _CloudFailure("rejected", "invalid_contract") from None
            return None


def _read_error(error: urllib.error.HTTPError) -> Tuple[Optional[str], Optional[str]]:
    """The cloud's error code and reason: a flat ``{"error": code}`` (409
    ``not_opted_in``) or the envelope ``{"error": {"code", "reason"}}``. Only
    these stable words are read; the cloud's message is never passed on."""

    try:
        raw = error.read(MAX_RESPONSE_BYTES)
        value = json.loads(raw.decode("utf-8")) if raw else None
    except (OSError, UnicodeDecodeError, ValueError):
        return None, None
    found = value.get("error") if isinstance(value, dict) else None
    if isinstance(found, str):
        return found, None
    if isinstance(found, dict):
        code, reason = found.get("code"), found.get("reason")
        return (code if isinstance(code, str) else None,
                reason if isinstance(reason, str) else None)
    return None, None


def _retry_after(headers: object) -> Optional[int]:
    value = headers.get("Retry-After") if headers is not None else None
    if value is None or not str(value).strip().isdigit():
        return None
    return min(int(str(value).strip()), MAX_RETRY_AFTER_S)


def _failure_for(
    status: int, error_code: Optional[str], reason: Optional[str], headers: object
) -> _CloudFailure:
    if status == 401:
        return _CloudFailure("rejected", "invalid_key")
    if status == 403:
        # The team has no partner agreement (any more): its own word, so a host
        # can tell an ended agreement from a refused key.
        return _CloudFailure("rejected", "no_agreement" if reason == "no_agreement" else "forbidden")
    if status == 400:
        return _CloudFailure("rejected", "invalid_report")
    if status == 409 and error_code == "not_opted_in":
        return _CloudFailure("not_opted_in", "not_opted_in")
    if status == 429:
        return _CloudFailure("unavailable", "rate_limited", _retry_after(headers))
    if status in (404, 503):
        return _CloudFailure("unavailable", "not_configured", _retry_after(headers))
    return _CloudFailure("unavailable", "unavailable", _retry_after(headers))
