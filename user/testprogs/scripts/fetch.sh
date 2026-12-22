# What `fetch` does to the files it writes to, in a folder it makes in $1 (phase 11 milestone 4,
# Task 12). The fude-net boot runs it in Fude, once in /tmp (`ramfsd`) and once in the home
# (`kurafsd`); the pages are `httpfake`'s (user/testprogs/src/pages.rs).
#
# It says a line for each case that went right. The first that did not is its last: what
# `fetch` did, what it had to do, the folder, and a line with FAILED, which fails the boot.

site=http://127.0.0.1
dir=$1/net-check
page=$dir/page
old='the old page'

fail() {
    echo "fetch exited with $status and said:"
    echo "$said"
    echo 'wanted:'
    echo "$2"
    ls -la "$dir"
    echo "FAILED: $1"
    exit 1
}

# Fetches $1 to the page's file, which must end with the status $2 and say $3. What follows are
# more options for fetch.
get() {
    path=$1 wants=$2 says=$3
    shift 3
    said=$(fetch "$@" -o "$page" "$site/$path" 2>&1)
    status=$?
    [ "$status" = "$wants" ] && [ "$said" = "$says" ] || fail "/$path" "status $wants and: $says"
}

# An old page with the mode $1.
put_old() {
    rm -f "$page"
    echo "$old" > "$page"
    chmod "$1" "$page"
}

# The page's file must hold the line $1 and nothing else, with the mode $2.
holds() {
    [ "$(cat "$page"; echo .)" = "$1
." ] || fail "$page has other contents" "$1"
    [ "$(ls -l "$page" | cut -d' ' -f1)" = "$2" ] || fail "$page has another mode" "$2"
}

parts() {
    ls -a "$dir" | grep '^\.fetch\.'
}

no_parts() {
    [ -z "$(parts)" ] || fail 'a .fetch file was left' 'none'
}

mkdir "$dir" || fail "cannot make $dir" 'a new folder'

put_old 600
get page 0 "$page: 14 bytes"
holds 'sumi fetch ok' '-rw-------'
no_parts
echo "$dir: replaced a file of mode 600"

put_old 444
get page 0 "$page: 14 bytes"
holds 'sumi fetch ok' '-r--r--r--'
no_parts
echo "$dir: replaced a file of mode 444"

put_old 600
get cut 1 "fetch: $site/cut: ended early, after 100 bytes; $page is unchanged"
holds "$old" '-rw-------'
no_parts
echo "$dir: a cut chunked page changed nothing"

get silent 1 "fetch: $site/silent: timed out, after 100 of 200 bytes; $page is unchanged" -T 2
holds "$old" '-rw-------'
no_parts
echo "$dir: a silent server changed nothing"

# The one failure that keeps what came. Its file's name has a number nobody can know before.
said=$(fetch -o "$page" "$site/early" 2>&1)
status=$?
part=$dir/$(parts)
want="fetch: $site/early: ended early, after 100 of 200 bytes; what came is in $part"
[ "$status" = 1 ] && [ "$said" = "$want" ] || fail /early "status 1 and: $want"
[ "$(cat "$part" | wc -c | tr -d ' ')" = 100 ] || fail "$part is not what came" '100 bytes'
rm "$part"
holds "$old" '-rw-------'
no_parts
echo "$dir: a page that ended early is kept beside the old one"

rm "$page"
get nothing 1 "fetch: $site/nothing: 404 Not Found"
# Nothing listens there. That it was asked at all says that the trusted certificates were read.
get secure 1 'fetch: https://127.0.0.1/page: cannot connect to 127.0.0.1: Connection refused'
[ -z "$(ls -a "$dir" | grep page)" ] || fail 'a page was made' 'none'
echo "$dir: no file for a 404 or a missing https server"
