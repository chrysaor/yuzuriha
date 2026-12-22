# Invoked by /bin/sh -c with a fixed policy and executable from the supervisor.
set -eu
ulimit -c 0
ulimit -S -t 1
ulimit -H -t 3
if [ "$1" = address-space ]; then
    # Linux reports virtual memory in KiB. Refuse a weaker policy.
    cap=67108864
    soft=$(ulimit -S -v)
    hard=$(ulimit -H -v)
    [ "$soft" = unlimited ] || [ "$soft" -ge "$cap" ] || exit 26
    [ "$hard" = unlimited ] || [ "$hard" -ge "$cap" ] || exit 26
    ulimit -S -v "$cap"
    ulimit -H -v "$cap"
fi
shift
exec "$@"
