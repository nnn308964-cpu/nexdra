"""Outbound-connection guard for the model providers (every request of this module goes through `http._open`).

It answers three questions before a credential leaves the machine:

1. WHERE does the connection really go?  The host name is resolved here, EVERY address is checked, and the connection is made to
   an address that was checked (so a second DNS answer cannot swap in another one between the check and the connect).
   * cloud-metadata and link-local (169.254.0.0/16, fe80::/10), unspecified, multicast and broadcast addresses are always refused;
   * a NAME (not a literal address) that resolves to a loopback, private, CGNAT or unique-local address is refused (the classic
     DNS-rebinding way to reach an internal service) unless the name is `localhost` or is listed in `NEXDRA_ALLOW_PRIVATE_HOSTS`
     (comma separated: `ollama.lan,box.local`);
   * a literal address typed by the person (`http://192.168.1.5:11434`, `http://127.0.0.1:8080`) is their explicit choice and is
     allowed unless it is one of the always-refused kinds.
2. Is the credential sent in the clear?  A request that carries a credential header (Authorization, x-api-key, ...) over plain
   `http://` to anything but loopback is refused.
3. Where does a REDIRECT lead?  Python's urllib keeps the Authorization header on a redirect; a provider never needs to send the
   client to another host, so a redirect to a different host, or from https to http, is refused (at most 3 same-host redirects).

Not covered (read this before relying on it): when an environment proxy applies to a URL the connection goes to the proxy, which
resolves the name itself, so the address check is skipped for that request (the credential, scheme and redirect rules still apply);
only the module's provider traffic is guarded (the updater has its own checks; extensions and shell commands are not covered);
the guard does not inspect response bodies.
"""
from __future__ import annotations

import http.client
import ipaddress
import os
import socket
import urllib.error
import urllib.parse
import urllib.request
from typing import Callable, Iterable, List, Optional

_CREDENTIAL_HEADERS = {"authorization", "x-api-key", "api-key", "x-goog-api-key", "proxy-authorization", "cf-aig-authorization"}
MAX_REDIRECTS = 3


class Refused(Exception):
    """The guard refused a connection. The message says why and never contains a credential."""


def _always_refused(ip: "ipaddress._BaseAddress") -> Optional[str]:
    if getattr(ip, "ipv4_mapped", None) is not None:
        ip = ip.ipv4_mapped
    if ip.is_link_local:
        return "link-local address (this range includes the cloud metadata service)"
    if ip.is_unspecified:
        return "unspecified address"
    if ip.is_multicast:
        return "multicast address"
    if isinstance(ip, ipaddress.IPv4Address) and ip == ipaddress.IPv4Address("255.255.255.255"):
        return "broadcast address"
    return None


def _internal(ip: "ipaddress._BaseAddress") -> Optional[str]:
    if getattr(ip, "ipv4_mapped", None) is not None:
        ip = ip.ipv4_mapped
    if ip.is_loopback:
        return "loopback address"
    if ip.is_private:
        return "private address"
    if isinstance(ip, ipaddress.IPv4Address) and ip in ipaddress.ip_network("100.64.0.0/10"):
        return "carrier-grade NAT address"
    if ip.is_reserved:
        return "reserved address"
    return None


def _allowed_private(env: Optional[dict] = None) -> set:
    raw = (env if env is not None else os.environ).get("NEXDRA_ALLOW_PRIVATE_HOSTS", "")
    return {h.strip().lower().rstrip(".") for h in raw.split(",") if h.strip()}


def _literal(host: str):
    try:
        return ipaddress.ip_address(host)
    except ValueError:
        return None


def check_addresses(host: str, addresses: Iterable[str], env: Optional[dict] = None) -> None:
    """Raises `Refused` unless every address the name resolved to may be contacted."""
    host = host.lower().rstrip(".")
    lit = _literal(host)
    for a in addresses:
        try:
            ip = ipaddress.ip_address(a.split("%")[0])
        except ValueError:
            raise Refused(f"{host}: unusable address {a!r}") from None
        why = _always_refused(ip)
        if why:
            raise Refused(f"{host} -> {a}: {why}")
        if lit is None and host != "localhost" and host not in _allowed_private(env):
            why = _internal(ip)
            if why:
                raise Refused(f"{host} resolves to {a}, a {why}; a name must not point inside the machine or the network "
                              f"(add it to NEXDRA_ALLOW_PRIVATE_HOSTS if that is intended)")


def check_request(url: str, headers: dict) -> None:
    """Scheme, credentials-in-URL and credentials-in-the-clear rules (no network access)."""
    u = urllib.parse.urlparse(url)
    if u.scheme not in ("http", "https"):
        raise Refused(f"scheme {u.scheme or '(none)'!r} is not allowed (http and https only)")
    if u.username or u.password:
        raise Refused("credentials inside the URL are not allowed (they would be kept in logs and history)")
    host = (u.hostname or "").lower()
    if not host:
        raise Refused("the URL has no host")
    if u.scheme == "http" and any(k.lower() in _CREDENTIAL_HEADERS for k in headers):
        lit = _literal(host)
        loop = host == "localhost" or (lit is not None and lit.is_loopback) or host in _allowed_private()
        if not loop:
            raise Refused(f"refusing to send a credential over plain http to {host}; use https (plain http is accepted only for "
                          f"loopback, or for a host listed in NEXDRA_ALLOW_PRIVATE_HOSTS)")


def _resolve(host: str, port: int) -> List[str]:
    return [i[4][0] for i in socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)]


def guarded_create_connection(address, timeout=socket._GLOBAL_DEFAULT_TIMEOUT, source_address=None,
                              resolver: Callable[[str, int], List[str]] = _resolve, env: Optional[dict] = None):
    """Drop-in for socket.create_connection: resolves, checks every address, connects to a checked address."""
    host, port = address
    lit = _literal(host)
    addrs = [host] if lit is not None else resolver(host, port)
    check_addresses(host, addrs, env)
    last: Optional[OSError] = None
    for a in addrs:
        try:
            return socket.create_connection((a, port), timeout, source_address)
        except OSError as e:
            last = e
    raise last if last is not None else OSError(f"no address for {host}")


class _GuardedHTTPConnection(http.client.HTTPConnection):
    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        self._create_connection = guarded_create_connection


class _GuardedHTTPSConnection(http.client.HTTPSConnection):
    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        # TLS is still verified against the NAME (server_hostname), not the address the connection was made to.
        self._create_connection = guarded_create_connection


class _GuardedHTTPHandler(urllib.request.HTTPHandler):
    def http_open(self, req):
        return self.do_open(_GuardedHTTPConnection, req)


class _GuardedHTTPSHandler(urllib.request.HTTPSHandler):
    def https_open(self, req):
        return self.do_open(_GuardedHTTPSConnection, req, context=self._context)


class _SafeRedirect(urllib.request.HTTPRedirectHandler):
    max_redirections = MAX_REDIRECTS

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old, new = urllib.parse.urlparse(req.full_url), urllib.parse.urlparse(urllib.parse.urljoin(req.full_url, newurl))
        if new.scheme not in ("http", "https"):
            raise urllib.error.URLError(f"redirect refused: scheme {new.scheme!r}")
        if old.scheme == "https" and new.scheme == "http":
            raise urllib.error.URLError("redirect refused: it would downgrade https to http")
        if (old.hostname or "").lower() != (new.hostname or "").lower():
            raise urllib.error.URLError("redirect refused: a provider endpoint may not send the client to another host "
                                        "(the request carries a credential)")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _proxied(url: str) -> bool:
    u = urllib.parse.urlparse(url)
    if urllib.request.getproxies().get(u.scheme) is None:
        return False
    return not urllib.request.proxy_bypass(u.hostname or "")


def build_opener(url: str, headers: dict) -> urllib.request.OpenerDirector:
    """The opener for one provider request. Raises `Refused` before any connection when the URL or headers break a rule."""
    check_request(url, headers)
    host = (urllib.parse.urlparse(url).hostname or "").lower()
    lit = _literal(host)
    local = host == "localhost" or (lit is not None and lit.is_loopback)
    if local:
        # Local endpoints never go through a configured proxy (unchanged behaviour); the address check still runs.
        return urllib.request.build_opener(urllib.request.ProxyHandler({}), _GuardedHTTPHandler, _GuardedHTTPSHandler, _SafeRedirect)
    if _proxied(url):
        return urllib.request.build_opener(_SafeRedirect)
    return urllib.request.build_opener(_GuardedHTTPHandler, _GuardedHTTPSHandler, _SafeRedirect)
