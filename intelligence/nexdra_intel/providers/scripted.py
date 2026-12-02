"""Deterministic in-process provider for tests and offline development. Not a real model."""
from __future__ import annotations

from typing import Iterator, List

from ..provider import Provider
from ..types import (Cancellation, ErrorKind, ModelInfo, ProviderError, Request, Response, StreamEvent, Usage)


class ScriptedProvider(Provider):
    """Replays queued results: each item is a Response or a ProviderError to raise. Echoes when empty."""

    def __init__(self, name: str = "scripted", models: List[ModelInfo] = None, script=None, local: bool = True, delays=None,
                 listable: bool = True):
        self.name = name
        self.models = models or []
        self.script = list(script or [])
        self.delays = list(delays or [])
        self._local = local
        self.listable = listable
        self.calls: List[Request] = []
        self.down = False

    @property
    def is_local(self) -> bool:
        return self._local

    def _next(self, req: Request) -> Response:
        self.calls.append(req)
        if self.down:
            raise ProviderError(ErrorKind.CONNECTION, "endpoint down", self.name)
        if self.script:
            item = self.script.pop(0)
            if self.delays:
                import time
                time.sleep(self.delays.pop(0))
            if isinstance(item, ProviderError):
                raise item
            return item
        last = req.messages[-1].text() if req.messages else ""
        return Response(model=req.model, text=f"echo: {last}", usage=Usage(len(last), len(last)), provider=self.name)

    def generate(self, req: Request, cancel: Cancellation = None) -> Response:
        if cancel is not None and cancel.cancelled:
            raise ProviderError(ErrorKind.CANCELLED, "cancelled", self.name)
        return self._next(req)

    def stream(self, req: Request, cancel: Cancellation = None) -> Iterator[StreamEvent]:
        r = self._next(req)
        words = r.text.split(" ")
        for i, word in enumerate(words):
            if cancel is not None and cancel.cancelled:
                raise ProviderError(ErrorKind.CANCELLED, "cancelled", self.name)
            # Re-joining the chunks must give back exactly the scripted text.
            yield StreamEvent("text", text=word + (" " if i < len(words) - 1 else ""))
        for t in r.tool_calls:
            yield StreamEvent("tool_call", tool_call=t)
        if getattr(r, "reasoning_summary", None):
            yield StreamEvent("reasoning_summary", text=r.reasoning_summary)
        yield StreamEvent("usage", usage=r.usage)
        yield StreamEvent("done", finish_reason=r.finish_reason)

    def list_models(self) -> List[ModelInfo]:
        if not self.listable:
            return super().list_models()
        if self.down:
            raise ProviderError(ErrorKind.CONNECTION, "endpoint down", self.name)
        return list(self.models)

    def check_connection(self) -> bool:
        if self.down:
            raise ProviderError(ErrorKind.CONNECTION, "endpoint down", self.name)
        return True
