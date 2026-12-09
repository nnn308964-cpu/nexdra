# sessions
Summary: Listing saved sessions and conversations, and showing one as messages.
Commands: nexdra sessions

nexdra sessions lists sessions; nexdra conversations lists conversations and nexdra conversations --open ID shows one as messages. A snapshot holds the prompt and transcript (credential patterns are replaced by [REDACTED] when it is saved); resuming a conversation needs its snapshot, so removing snapshots (see the storage page) ends that. nexdra inspect --session ID shows a session's record.
