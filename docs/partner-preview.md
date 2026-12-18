# Partner preview: partner key and usage reports

> **Preview.** Contract §42 (`docs/contracts/local-read-v1.md` in the Engine
> repository). Python reference first; the other bindings follow the same wire
> contract. It may change in minor releases.

A product that embeds LeanCTX runs under a signed Thinkery agreement, priced as a
**licence** or by **usage**. The cloud issues the partner a key
(`lcpk_<key_id>_<secret>`). For a usage agreement the SDK reports how much it was
used: counts only, never content, and only when the agreement opts in.

```python
from leanctx_sdk import AgentContext
from leanctx_sdk.preview import PartnerKey, PartnerUsageMeter

meter = PartnerUsageMeter(PartnerKey.from_env(), meter="web-1")  # LEANCTX_PARTNER_KEY

with AgentContext(project_root) as agent:
    ...
    meter.record_session(agent.metrics)    # in memory, no network

result = meter.report()                     # e.g. once an hour, and at shutdown
if result.state == "unavailable":
    ...                                     # counts are kept; report again later
```

## What is counted

| Counter | Source |
|---|---|
| `sessions` | one per `record_session` |
| `tool_calls`, `original_tokens`, `output_tokens`, `saved_tokens` | `AgentMetrics` of the session |
| `egress_admissions` | `meter.add("egress_admissions")` per admitted model request |

Nothing else: no paths, prompts, tool arguments, results, host names, user names
or timestamps. `period` is the UTC date the counts belong to; `meter` is your label
for one process or deployment (`[a-z0-9_.-]{1,64}`).

Use one `PartnerUsageMeter` per meter label, and give every process its own label.
The cloud keeps the highest count per `(key, meter, day)`, so two meters (or two
processes) reporting under the same label overwrite each other and the smaller
counts are lost.

## When the SDK talks to the cloud

Only when you call `meter.contract()` or `meter.report()`, never in the
background. `report()` first reads your agreement (`GET /v1/partner/contract`,
once per meter). With `usage_reporting: false` it returns `not_opted_in` and sends
nothing. Otherwise it sends one report per pending day (`POST /v1/partner/usage`).

Reports are cumulative per day and their body is canonical JSON with
`report_id = sha256(body)`: a retry sends the same bytes, and the cloud keeps the
highest count per counter, so nothing is counted twice. A past day is dropped once
the cloud acknowledged it. The cloud takes days up to 35 back; an older day that was
never acknowledged is dropped unsent and named in `result.expired`.

## Result states

`sent`, `nothing_to_report`, `not_opted_in`, `rejected` (`invalid_key`,
`no_agreement` (your team has no partner agreement, or it ended), `forbidden`,
`invalid_report`, `invalid_contract`, `invalid_ack`) and `unavailable`
(`unavailable`, `rate_limited`, `not_configured`; `retry_after_s` when the cloud
named a wait).

## Key handling

The secret is sent only as a bearer token to the configured cloud origin
(`https`; `http` only on loopback). Redirects are not followed. The key never
appears in `repr`, errors or reports and is never written to disk.
