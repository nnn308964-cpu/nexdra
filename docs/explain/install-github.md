# install-github
Summary: Installing a feature package from a trusted GitHub repository: inspected first, pinned to a commit, installed disabled.
Commands: nexdra install-github

Only the person runs this. The repository must be the official one or one they added with nexdra trust add; otherwise nothing is downloaded. The first run (no --confirm) fetches it into a quarantine folder no tool can reach, validates it as a data-only feature package (skills, workflows, agents; no scripts) and reports the exact commit and files; nothing is installed. Installing needs nexdra install-github OWNER/NAME --commit SHA --confirm, which fetches that same commit and installs it disabled; enabling is a separate decision (nexdra features enable). Update, rollback and removal are nexdra features upgrade, rollback and remove. A package is text a model may later follow, so enable only what you trust.
