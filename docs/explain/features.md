# features
Summary: Installable feature packages (tools, skills, workflows) with dependency checks and rollback.
Commands: nexdra features

nexdra features list shows packages; validate, install (installed disabled), upgrade, enable, disable, rollback and remove manage them; remove is refused while another package depends on it. Registries are local folders with an index and optional signatures: registry-add needs the registry's public key or an explicit allow-unsigned. get installs from a registry after checking SHA-256 and installing dependencies first, and undoes everything on failure. A damaged package is disabled, never deleted (nexdra features recover). Installing a package does not sandbox what it runs.
