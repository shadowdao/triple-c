FROM python:3.11-slim

# The python:3.11 images freeze the pip and setuptools that shipped with that
# CPython branch (pip 24.0, setuptools 79), and both have since collected
# advisories: pip path traversal / tar-symlink / index-URL handling
# (CVE-2025-8869, CVE-2026-1703, CVE-2026-3219, CVE-2026-6357, CVE-2026-8643,
# CVE-2026-13346) and setuptools sdist/legacy-wheel path issues
# (CVE-2026-59890, GHSA-xmj3-9gf7-h52w). Upgrade them first, so the installs
# below also run under a patched pip.
#
# faster-whisper and the engines below it have versions, or what is in the image
# would depend on the build's cache.
RUN pip install --no-cache-dir --upgrade "pip>=26.2" "setuptools>=84.1" \
    && pip install --no-cache-dir \
    faster-whisper==1.2.1 \
    ctranslate2==4.8.5 \
    onnxruntime==1.32.0 \
    fastapi \
    uvicorn[standard] \
    python-multipart

# onnxruntime, which looks for speech, tells Microsoft that it is used. Nothing that was
# said is in that, but nobody is to be told anything: test_server.py looks.
ENV ORT_DISABLE_TELEMETRY=1

COPY server.py /app/server.py

# The name of a model that is to be in the image, as in web/compose.voice.example.yml: then
# the container needs no way to the internet. Without one it fetches its model when it starts.
ARG MODEL_INSIDE=""
RUN [ -z "$MODEL_INSIDE" ] || python -c "import sys; from app.server import fetched; fetched(sys.argv[1])" "$MODEL_INSIDE"

EXPOSE 9876

CMD ["uvicorn", "app.server:app", "--host", "0.0.0.0", "--port", "9876"]
