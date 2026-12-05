# The machine `box` for scripts/box: a Linux host reached over real ssh, as a
# remote machine is. One login user, `can`, with a plain sh and no password;
# scripts/box puts the run's key in its authorized_keys.
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends openssh-server ca-certificates curl procps \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir -p /run/sshd \
 && useradd -m -s /bin/sh can \
 && passwd -d can \
 && printf 'PasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitRootLogin no\nAllowUsers can\n' > /etc/ssh/sshd_config.d/box.conf
EXPOSE 22
CMD ["/usr/sbin/sshd", "-D", "-e"]
