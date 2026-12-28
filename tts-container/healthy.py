"""For Docker's health check: ends well if the server answers, with or without TLS."""

import os
import ssl
import urllib.request

is_encrypted = bool(os.environ.get("UVICORN_SSL_CERTFILE"))
# It is this container itself, by an address that no certificate has.
context = ssl._create_unverified_context() if is_encrypted else None
address = f"{'https' if is_encrypted else 'http'}://127.0.0.1:{os.environ['UVICORN_PORT']}/health"
urllib.request.urlopen(address, timeout=5, context=context).read()
