FROM alpine:3.22
RUN apk add --no-cache python3 iproute2 wireguard-tools iputils
COPY agent.py /agent.py
ENTRYPOINT ["python3", "/agent.py"]
CMD ["daemon"]
