# create
Summary: Drafting a skill package safely: scaffold a valid skeleton, edit it, check it; the person installs it.
Commands: nexdra create

nexdra create scaffold DRAFT_FOLDER --id ID writes a valid data-only skill package (feature.json, skills/ID/skill.json, SKILL.md) into a new or empty folder in the workspace. Edit SKILL.md with your ordinary write tool: plain instructions saying when to use it, the steps, and what to check. nexdra create check DRAFT_FOLDER runs the same strict validation as every installed feature and reports what it would provide; it installs nothing. You cannot install or enable: the person decides with nexdra features install (installed disabled) and nexdra features enable. A draft may not contain scripts or code; if it needs code, tell the person instead.
