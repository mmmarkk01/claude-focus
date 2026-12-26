#!/bin/sh
# Runs as root after installing the .deb or .rpm, which can't change the settings
# of each user. Only the first time: dpkg gives an update the old version as $2,
# rpm counts the installed versions in $1.
case "$1 ${2:-}" in
    "configure " | "1 ")
        cat <<'TEXT'

claude-focus is installed. Now run this once, as yourself (without sudo):

    claude-focus setup

TEXT
        ;;
esac
