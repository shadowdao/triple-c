# A stand-in for the service, which knows what the updater needs of it.
FROM postgres:18-alpine
COPY triple-c-web /usr/local/bin/triple-c-web
ARG VERSION KIND
ENV VERSION=$VERSION KIND=$KIND PGHOST=db PGUSER=tcw PGPASSWORD=tcw-test
# The base has another one.
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/triple-c-web"]
