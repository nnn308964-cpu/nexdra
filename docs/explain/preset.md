# preset
Summary: The permission mode a project folder starts in.
Commands: nexdra preset

nexdra preset set acs|traditional|hybrid stores a mode for the project in the current folder; show and clear. It is used when no --permission-mode flag is given (order: flag, project preset, the agent's stored mode, the default). It lives with the person's settings, never inside the project. It only selects among the three existing modes.
