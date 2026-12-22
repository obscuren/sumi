# Much data through `nc`, and through `fetch` before it (phase 11 milestone 4, Task 12). The
# fude-net boot runs it in Fude; the other sides are `httpfake` and `ncpeer`, which looks at
# every byte it gets and logs how many there were.
#
# It says a line for each case that went right. The first that did not is its last: what the
# tool did, and a line with FAILED, which fails the boot.

# More than a connection's buffers hold, in both directions (ncpeer.rs, BOTH_BYTES).
bytes=163840
dir=/tmp/nc-check

fail() {
    echo "$1 exited with $status and said:"
    echo "$said"
    echo "FAILED: $2"
    exit 1
}

# Fetches /$1/$2 to the file $3.
get() {
    said=$(fetch -q -o "$3" "http://127.0.0.1/$1/$2" 2>&1)
    status=$?
    [ "$status" = 0 ] && [ -z "$said" ] || fail fetch "/$1/$2"
}

# Sends the file $1 to the peer that ends its own side at once: all of it must go.
sink() {
    said=$(nc 127.0.0.1 7010 < "$1" 2>&1)
    status=$?
    [ "$status" = 0 ] && [ -z "$said" ] || fail nc "sending $1"
}

mkdir "$dir" && cd "$dir" || {
    echo "FAILED: cannot make $dir"
    exit 1
}

get bytes "$bytes" by-length
sink by-length
echo "fetched $bytes bytes by length, and sent them"

get chunked "$bytes" in-chunks
sink in-chunks
echo "fetched $bytes bytes in chunks, and sent them"

said=$(nc 127.0.0.1 7011 < by-length 2>&1 > back)
status=$?
[ "$status" = 0 ] && [ -z "$said" ] || fail nc 'both ways'
sink back
echo "$bytes bytes went both ways at once"

# Six datagrams, sent without waiting for an answer: well within what netd holds each way.
get bytes 8192 datagrams
said=$(nc -u -w 2 127.0.0.1 7012 < datagrams 2>&1 > echoed)
status=$?
[ "$status" = 0 ] && [ -z "$said" ] || fail nc 'the datagrams'
[ "$(cat echoed; echo .)" = "$(cat datagrams; echo .)" ] || {
    said="$(cat echoed | wc -c) bytes"
    fail nc 'the datagrams came back otherwise'
}
echo "8192 bytes in datagrams came back"
