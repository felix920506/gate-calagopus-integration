# gate-agent: Python and PyYAML on Alpine, nothing else.
FROM alpine:3.22
RUN apk add --no-cache python3 py3-yaml
COPY gate-agent.py /usr/local/bin/gate-agent
ENV PYTHONUNBUFFERED=1
ENTRYPOINT ["python3", "-I", "/usr/local/bin/gate-agent"]
