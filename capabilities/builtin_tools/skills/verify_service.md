# verify_service (tool version 1.x)

`verify_service` checks that a service you started on this machine is really running and answering. A command that returned successfully is NOT proof that the service works; use this tool before you say it does. It changes nothing and needs no permission.

## Use it for
- Confirming a local web server, API or port you started (`python -m http.server 8765`) after you start it.
- Finding out why it does not work: the result lists the process, the port and the HTTP answer separately.

## Not for
- Any address that is not this machine. Only `localhost`, `127.0.0.1` and `::1` are accepted; anything else is refused (external access is a different permission).

## Input
- `port` (required, integer).
- `host` (optional): `127.0.0.1` by default; `localhost` or `::1` also work.
- `pid` (optional): the process id you recorded when you started it; the tool then says whether it is still running.
- `http` (optional, boolean, default true): send an HTTP GET; false checks only the port.
- `path` (optional, default `/`), `expect_status` (optional), `expect_body_contains` (optional text).
- `timeout_ms` (optional, 100 to 10000, default 3000).
- Example: `{"port":8765,"pid":18432,"path":"/","expect_status":200}`.

## Output
`result` is `VERIFIED` only when every check you asked for passed, otherwise `UNVERIFIED` with `failed` listing what did not. Also `process`, `port_state`, `http_status`, `headers`, `body_preview`. A refusal has `status: "refused"`.

## Permissions and risk
No category, no side effects; redirects are not followed and the answer is cut at 16 KiB. A service that is slow to start may need a second call a moment later.

## Errors
`UNVERIFIED` is an honest answer: report it as unverified and say what failed. Do not claim the task is complete on a failed check.
