# A throwaway Ubuntu 24.04 desktop for driving Depot's real window in tests. Nothing here runs
# on the computer that starts it. Depot itself is built outside and mounted in (see run.sh).
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        libgtk-4-1 libadwaita-1-0 adwaita-icon-theme-full libglib2.0-bin \
        xvfb xauth dbus dbus-x11 at-spi2-core python3 python3-gi gir1.2-atspi-2.0 \
        x11-apps netpbm xdotool sudo \
        tar xz-utils bzip2 zstd zip unzip squashfs-tools coreutils \
        hello cowsay sl \
    && rm -rf /var/lib/apt/lists/*

# Two tiny apps packaged as .debs, with menu entries, for the uninstall journeys
RUN for app in notes paint; do \
        d=/tmp/depot-demo-$app; \
        mkdir -p $d/DEBIAN $d/usr/bin $d/usr/share/applications; \
        printf 'Package: depot-demo-%s\nVersion: 1.0\nArchitecture: all\nMaintainer: tests <t@example.invalid>\nDescription: Demo %s app for Depot tests\n' $app $app > $d/DEBIAN/control; \
        printf '#!/bin/sh\nsleep 1\n' > $d/usr/bin/depot-demo-$app; chmod 755 $d/usr/bin/depot-demo-$app; \
        printf '[Desktop Entry]\nType=Application\nName=Demo %s\nComment=A demo app\nExec=depot-demo-%s\nIcon=applications-graphics\nCategories=Utility;\n' $app $app > $d/usr/share/applications/depot-demo-$app.desktop; \
        mkdir -p /opt/demo-debs && dpkg-deb -b $d /opt/demo-debs/depot-demo-$app.deb >/dev/null && dpkg -i /opt/demo-debs/depot-demo-$app.deb && rm -rf $d; \
    done

# Root steps go through Depot's real helper. There's no password prompt in a container, so
# pkexec is a shim that hands the command to sudo, which this test user may use freely.
# the same user id as the one running the tests, so mounted folders can be read and written
RUN userdel -r ubuntu 2>/dev/null; useradd -m -u 1000 -s /bin/bash tester \
    && echo 'tester ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/tester \
    && printf '#!/bin/sh\n[ -n "$DEPOT_TEST_SLOW" ] && sleep "$DEPOT_TEST_SLOW"\nexec sudo -n "$@"\n' > /usr/local/bin/pkexec \
    && chmod 755 /usr/local/bin/pkexec \
    && mkdir -p /usr/libexec/depot

USER tester
WORKDIR /home/tester
