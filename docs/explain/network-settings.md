# network-settings
Summary: Timeouts, retries and continuation of model requests.
Commands: nexdra network

nexdra network show lists the settings; nexdra network set KEY VALUE changes one; reset restores the defaults. Keys: idle_timeout_s (5-600, how long a model may stay silent), total_factor (1-60), max_stream_s (30-3600), retries_same (0-5, same-model retries after a connection or timeout failure), continue_min_chars, status_after_s, stream_fallback and partial_continue (true or false). A damaged or out-of-range value is ignored with a warning, never fatal.
