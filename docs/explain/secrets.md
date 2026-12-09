# secrets
Summary: Use a stored secret in a shell command without ever seeing its value.
Commands: nexdra secrets

The person stores a secret with nexdra secrets set NAME (the value is typed hidden). In an sh command write {{secret:NAME}} where the value belongs, inside double quotes or unquoted, never inside single quotes: curl -H "Authorization: Bearer {{secret:GITHUB}}" https://api.github.com/user.

The command is shown to the person with the placeholder and needs their approval. The value reaches the command only as an environment variable, and every stored value is removed from the command's output. It will not catch a value the command transforms (base64, splitting), so never ask a command to do that. An unknown name stops the command before it runs.
