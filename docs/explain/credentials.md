# credentials
Summary: Stored provider keys can be kept encrypted instead of in a plaintext file.
Commands: nexdra config

nexdra config encrypt-credentials moves the keys Nexdra stores into an encrypted file (OpenSSL 3 needed) after checking it reads back identically, then deletes the plaintext file and its backup. Later keys stay encrypted; a changed file is refused. The key material sits in the same directory, so it protects a copied or backed-up file, not another process of the same user. nexdra doctor warns while keys are still plaintext.
