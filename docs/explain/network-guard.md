# network-guard
Summary: Provider requests refuse unsafe destinations and never leak a key through a redirect.
Commands: none (automatic; nexdra doctor shows the sandbox and key state)

Model-provider requests refuse: credentials inside the URL; a credential over plain http except to loopback; cloud-metadata and link-local addresses; a host name that resolves to a loopback or private address (unless the name is localhost or listed in NEXDRA_ALLOW_PRIVATE_HOSTS); and any redirect to another host or from https to http. A literal address the person typed, such as a LAN model server, still works. It guards provider traffic only.
