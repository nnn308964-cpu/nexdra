# pending
Summary: When nobody can be asked, a request for folder access waits for the person instead of being lost.
Commands: nexdra pending

If you call request_access while nobody can be asked (an unattended run), the request is queued and you are told it has no effect yet. Carry on with what does not need it and tell the person what is waiting. The person lists the queue with nexdra pending list and decides each request on its own: nexdra pending approve ID or reject ID. There is no approve-all, you cannot approve your own request, a request expires after 24 hours, at most 20 wait at once, and the path is checked again when the person approves.
