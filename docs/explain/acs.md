# acs
Summary: The Autonomous Capability System: how you obtain capabilities, and how the person controls them.
Commands: nexdra acs

You hold only a small baseline. When a call is refused with "capability not granted", call request_capability for exactly what the refusal names. The ACS policy decides: routine capabilities inside the workspace are granted automatically (short, limited in time); others ask the person. Every use is checked again, so an expired, revoked or out-of-scope grant does nothing. An explicit denial or an invariant (outside the workspace, protected storage, secrets, administration, a dangerous command) cannot be granted by asking. The person reads and changes all this with nexdra acs show, mode, policy, style, revoke; see the acs-styles page.
