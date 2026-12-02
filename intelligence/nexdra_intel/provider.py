"""Provider adapter interface. An adapter converts between a native API and the Nexdra interface."""
from __future__ import annotations

from typing import Callable, Iterator, List, Optional

from .types import (Cancellation, ErrorKind, ModelInfo, ProviderError, Request, Response, StreamEvent, Usage)


class Provider:
    """Base class. Adapters override the methods they support; the rest fail with UNSUPPORTED."""

    name = "provider"

    def generate(self, req: Request, cancel: Cancellation = None) -> Response:
        raise ProviderError(ErrorKind.UNSUPPORTED, "generate not supported", self.name)

    def stream(self, req: Request, cancel: Cancellation = None) -> Iterator[StreamEvent]:
        raise ProviderError(ErrorKind.UNSUPPORTED, "streaming not supported", self.name)

    def generate_streamed(self, req: Request, cancel: Cancellation = None,
                          on_text: Optional[Callable[[str], None]] = None) -> Response:
        """Streams when the provider can and assembles the normal Response; `on_text` gets each text chunk
        as it arrives. A provider without streaming falls back to one buffered call (on_text then gets the
        whole text once). A stream that ends without a `done` event is a bad response, never a partial success."""
        try:
            events = self.stream(req, cancel)
            first = next(events, None)
        except ProviderError as e:
            if e.kind != ErrorKind.UNSUPPORTED:
                raise
            r = self.generate(req, cancel)
            if on_text and r.text:
                on_text(r.text)
            return r
        text: List[str] = []
        calls = []
        usage = Usage()
        finish = ""
        rsum = None

        def all_events():
            if first is not None:
                yield first
            yield from events

        for ev in all_events():
            if ev.kind == "text":
                text.append(ev.text)
                if on_text:
                    on_text(ev.text)
            elif ev.kind == "tool_call" and ev.tool_call is not None:
                calls.append(ev.tool_call)
            elif ev.kind == "usage" and ev.usage is not None:
                usage = Usage(ev.usage.input_tokens if ev.usage.input_tokens is not None else usage.input_tokens,
                              ev.usage.output_tokens if ev.usage.output_tokens is not None else usage.output_tokens,
                              ev.usage.cached_input_tokens if ev.usage.cached_input_tokens is not None else usage.cached_input_tokens)
            elif ev.kind == "reasoning_summary" and ev.text:
                rsum = (rsum or "") + ev.text  # a summary the provider supplied; never raw reasoning
            elif ev.kind == "done":
                finish = ev.finish_reason or "stop"
        if not finish:
            raise ProviderError(ErrorKind.BAD_RESPONSE, "stream ended without a completion marker", self.name)
        return Response(model=req.model, text="".join(text), tool_calls=tuple(calls),
                        finish_reason="tool_calls" if calls else finish, usage=usage, provider=self.name, reasoning_summary=rsum)

    def list_models(self) -> List[ModelInfo]:
        """Providers without a model-list endpoint raise UNSUPPORTED; use manual registration."""
        raise ProviderError(ErrorKind.UNSUPPORTED, "model listing not supported; register models manually", self.name)

    def check_connection(self) -> bool:
        """True when the endpoint answers. Must not consume model tokens."""
        raise ProviderError(ErrorKind.UNSUPPORTED, "connection check not supported", self.name)

    @property
    def is_local(self) -> bool:
        return False
