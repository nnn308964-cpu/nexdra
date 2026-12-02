"""Intelligence module entry point: speaks module protocol v1 (JSON Lines on stdio)."""
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(ROOT, "protocols", "sdk", "python"))

from nexdra_protocol import Module  # noqa: E402
from nexdra_intel.prompts import PromptManager  # noqa: E402
from nexdra_intel.registry import ModelRegistry  # noqa: E402
from nexdra_intel.service import IntelligenceService, ServiceError, load_providers  # noqa: E402
from nexdra_intel.envconfig import EnvConfigError, from_env  # noqa: E402


def build(module: Module) -> IntelligenceService:
    providers_file = os.environ.get("NEXDRA_PROVIDERS_FILE", os.path.join(ROOT, "config", "providers.json"))
    providers = load_providers(providers_file) if os.path.exists(providers_file) else {}
    try:
        env = from_env(os.environ)
    except EnvConfigError as e:
        raise ServiceError(str(e)) from None
    preferred = ""
    if env is not None:
        for name in env.providers:
            if name in providers:
                raise ServiceError(f"provider name '{name}' is defined both in the providers file and the environment")
        providers.update(env.providers)
        preferred = env.preferred_key
    registry = ModelRegistry(os.environ.get("NEXDRA_REGISTRY_FILE", os.path.join(ROOT, "state", "model_registry.json")))
    prompts = PromptManager(os.environ.get("NEXDRA_PROMPTS_DIR", os.path.join(ROOT, "prompts")))
    prompts.load_all()
    svc = IntelligenceService(registry, providers, prompts, lambda t, p: module.notify("event", {"type": t, "payload": p}),
                              notify=module.notify, preferred=preferred)
    if env is not None:
        # The user named these models; availability is theirs to declare, the first request tells the truth.
        # Tool use is declared because the agent needs it; streaming is a documented feature of these APIs.
        for pname, mid in env.models:
            prov = providers[pname]
            registry.register_manual(pname, mid, availability="available", tools=True, streaming=True,
                                     endpoint=getattr(prov, "base_url", ""), is_local=prov.is_local)
        registry.save()
    return svc


def main() -> None:
    m = Module("intelligence")
    svc = build(m)
    for name, fn in svc.handlers().items():
        m.method(name)(fn)
    m.serve()


if __name__ == "__main__":
    try:
        main()
    except ServiceError as e:
        sys.stderr.write(f"intelligence: configuration error: {e}\n")
        sys.exit(2)
