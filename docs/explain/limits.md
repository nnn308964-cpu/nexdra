# limits
Summary: How many model requests may run per minute and at once, overall and per provider.
Commands: nexdra limits

nexdra limits set global.requests_per_minute 30 (and global.max_concurrent, provider.NAME.requests_per_minute, provider.NAME.max_concurrent, max_wait_s). Nothing is limited until set. A call waits up to max_wait_s for a slot, then is refused with the scope and the time of the next free slot. Concurrency limits are shared by every host process using the same state directory.
