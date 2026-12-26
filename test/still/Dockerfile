# The pretend desktop for run.py: docker build -t steer-still test/still
FROM ubuntu:24.04
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    xvfb xserver-xephyr openbox xdotool xinput imagemagick python3 python3-tk fonts-dejavu-core procps >/dev/null
