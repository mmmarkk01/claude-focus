#!/bin/sh
# Runs as root before removing the .deb or .rpm, and before an update (dpkg says
# "upgrade" then, and rpm counts 1 version that is left).
case "$1" in
    remove | 0)
        cat <<'TEXT'

This leaves what "claude-focus setup" added for a user, and Claude Code reports
an error for each hook whose program is gone. If you didn't run
"claude-focus setup --remove" first, install claude-focus again, run that and
then remove it.

TEXT
        ;;
esac
