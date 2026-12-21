# Minimal Alpine container that runs the catalog healthcheck.
# Usage:
#   docker build -f scripts/healthcheck.Dockerfile -t os-launcher-healthcheck .
#   docker run --rm os-launcher-healthcheck
FROM python:3.12-alpine

WORKDIR /app
COPY catalog/os-catalog.json catalog/os-catalog.json
COPY scripts/healthcheck.py scripts/healthcheck.py

RUN adduser -D -u 10001 checker
USER checker

ENTRYPOINT ["python3", "/app/scripts/healthcheck.py", "--catalog", "/app/catalog/os-catalog.json"]
