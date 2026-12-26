# Where test_apt.py runs: a system with real apt and dpkg that may be broken, and
# in /ws another one, which stands for the workspace. Built by run.sh.
FROM ubuntu:26.04
RUN apt-get update -q && apt-get install -y -q python3 apt-utils && apt-get clean \
  && rm -r /etc/apt/sources.list.d /var/lib/apt/lists \
  && mkdir -p /etc/apt/sources.list.d /var/lib/apt/lists/partial /ws/tmp /ws/dev /ws/proc /ws/repo \
  && cp -a /bin /etc /lib /lib64 /sbin /usr /var /root /ws/ \
  && chroot /ws useradd -m claude
