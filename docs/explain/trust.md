# trust
Summary: Which GitHub repositories may be used as a source; the default is only the official one.
Commands: nexdra trust

nexdra trust list shows them; nexdra trust add OWNER/NAME and remove OWNER/NAME change the list; nexdra trust check OWNER/NAME says official, trusted or untrusted. Only github.com. The official repository comes from release.conf and cannot be removed. Trust means the person allowed the source, not that its code is safe. nexdra install-github downloads only from a trusted source; nexdra update keeps its own official-source check.
