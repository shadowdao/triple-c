# syntax=docker/dockerfile:1
# A voice of one's own for the web service: see "This server's own voice" in
# web/README.md. Whoever builds this image gets espeak-ng and phonemizer in it, which are under
# the GPL-3.
FROM python:3.13-slim

# Made first, or the folder would have the rights of the files.
WORKDIR /model
# Compared by the SHA-256 that is written here. Kokoro is under the Apache License 2.0.
ADD --chmod=644 --checksum=sha256:6e742170d309016e5891a994e1ce1559c702a2ccd0075e67ef7157974f6406cb \
    https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.int8.onnx /model/model.onnx
ADD --chmod=644 --checksum=sha256:bca610b8308e8d99f32e6fe4197e7ec01679264efed0cac9140fe9c29f1fbf7d \
    https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin /model/voices.bin

WORKDIR /
# With the SHA-256 of each, so that what is in the image does not depend on the day. Then pip is
# not needed any more, and gathers advisories.
COPY requirements.txt /app/requirements.txt
RUN pip install --no-cache-dir --require-hashes --only-binary :all: -r /app/requirements.txt \
    && pip uninstall -y pip

# onnxruntime tells Microsoft that it is used. Nobody is to be told anything:
# test_server.py looks.
ENV ORT_DISABLE_TELEMETRY=1
# Nothing is written while it runs, so that it can be read-only.
ENV PYTHONDONTWRITEBYTECODE=1

COPY server.py healthy.py /app/

USER 10001:10001
EXPOSE 9877
# uvicorn reads these: UVICORN_SSL_CERTFILE and UVICORN_SSL_KEYFILE give it TLS.
ENV UVICORN_HOST=0.0.0.0 UVICORN_PORT=9877
HEALTHCHECK --interval=30s --timeout=10s --start-period=2m CMD ["python", "/app/healthy.py"]
# Each request in the log would say no more than that there was one.
CMD ["uvicorn", "app.server:app", "--no-access-log"]
