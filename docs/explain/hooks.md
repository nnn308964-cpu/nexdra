# hooks
Summary: Hooks that extensions add around tool calls and session events, and how to switch one off.
Commands: nexdra hooks

nexdra hooks list shows every hook, the order they run in and overlaps. nexdra hooks disable --id EXT:HOOK --reason TEXT --extensions DIR switches one off (audited) and enable turns it on again; only the person can. Built-in hooks exist, for example one that blocks a call whose arguments contain a credential value from the environment. Disabling a built-in protection is the person's decision, not yours.
