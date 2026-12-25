# `mv` and `cp` between the home, on the Kura disk, and /tmp, which is memory. No rename goes from one
# to the other, so `mv` has to copy, look, and only then remove. The fude-ps boot runs it in Fude.
#
# After each case the source and the target are looked at by what is in them. The script says a line
# for each case that went right. The first that did not is its last: what the tool did, what it had
# to do, and a line with FAILED, which fails the boot.

home=~/mv-check
tmp=/tmp/mv-check

fail() {
    echo "status $status and said:"
    echo "$said"
    echo "wanted: $2"
    echo "FAILED: $1"
    exit 1
}

# Runs a command, which must end with the status $1 and say $2.
run() {
    wants=$1 says=$2
    shift 2
    said=$("$@" 2>&1)
    status=$?
    [ "$status" = "$wants" ] && [ "$said" = "$says" ] || fail "$*" "status $wants and: $says"
}

# The file $1 must hold the line $2 and nothing else.
holds() {
    [ "$(cat "$1"; echo .)" = "$2
." ] || fail "$1 has other contents" "$(echo "$2" | cut -c1-40)"
}

# The file $1 must have the mode $2, and $3 in its line of `ls -l`.
looks() {
    row=$(ls -l "$1")
    [ "$(echo "$row" | cut -d' ' -f1)" = "$2" ] || fail "$1 has another mode: $row" "$2"
    [ -n "$(echo "$row" | grep "$3")" ] || fail "$1 has another time: $row" "$3"
}

# There must be nothing at $1.
gone() {
    [ ! -e "$1" ] || fail "$1 is still there" 'nothing'
}

# The folder $1 must have just the names $2, those with a dot too: no unfinished copy.
has() {
    names=$(ls -a "$1" | tr '\n' ' ')
    [ "$names" = "$2" ] || fail "$1 has: $names" "$2"
}

# A folder at $1 with a file, a folder with a file, and an empty folder.
make_trip() {
    mkdir -p "$1/in" "$1/empty"
    echo top > "$1/a"
    echo inner > "$1/in/b"
}

trip_is_at() {
    has "$1" 'a empty in '
    has "$1/in" 'b '
    has "$1/empty" ''
    holds "$1/a" top
    holds "$1/in/b" inner
}

mkdir "$home" "$tmp" || fail 'the folders for the check' 'two new folders'

echo one > "$home/a"
chmod 640 "$home/a"
touch -d @1000000000 "$home/a"
run 0 '' mv "$home/a" "$tmp"
gone "$home/a"
holds "$tmp/a" one
looks "$tmp/a" '-rw-r-----' ' 2001-09-'
run 0 '' mv "$tmp/a" "$home/b"
gone "$tmp/a"
holds "$home/b" one
looks "$home/b" '-rw-r-----' ' 2001-09-'
has "$home" 'b '
has "$tmp" ''
echo 'mv: a file went to /tmp and back, with its mode and time'

make_trip "$home/trip"
run 0 '' mv "$home/trip" "$tmp"
gone "$home/trip"
trip_is_at "$tmp/trip"
run 0 '' mv "$tmp/trip" "$home/back"
gone "$tmp/trip"
trip_is_at "$home/back"
echo 'mv: a folder went to /tmp and back'

echo newer > "$tmp/b"
run 0 '' mv "$tmp/b" "$home/b"
gone "$tmp/b"
holds "$home/b" newer
has "$home" 'b back '
echo 'mv: a file replaced another one'

touch -d @0 "$home/b"
run 0 '' mv "$home/b" "$tmp/zero"
gone "$home/b"
holds "$tmp/zero" newer
looks "$tmp/zero" '-rw-r--r--' ' - '
run 0 '' mv "$tmp/zero" "$home/zero"
gone "$tmp/zero"
holds "$home/zero" newer
looks "$home/zero" '-rw-r--r--' ' - '
echo 'mv: a file with the time 0 went to /tmp and back'

echo two > "$home/two"
mkdir "$tmp/many"
run 0 '' mv "$home/zero" "$home/two" "$home/back" "$tmp/many"
has "$home" ''
has "$tmp/many" 'back two zero '
holds "$tmp/many/zero" newer
holds "$tmp/many/two" two
trip_is_at "$tmp/many/back"
for tool in mv cp; do
    run 1 "$tool: $home/none: not a directory" "$tool" "$tmp/many/zero" "$tmp/many/two" "$home/none"
    gone "$home/none"
done
holds "$tmp/many/zero" newer
holds "$tmp/many/two" two
echo 'mv: several went into one folder, and nowhere without one'

make_trip "$home/trip"
make_trip "$tmp/trip"
echo older > "$tmp/trip/in/b"
run 1 "mv: $home/trip: not empty" mv "$home/trip" "$tmp"
trip_is_at "$home/trip"
holds "$tmp/trip/in/b" older
echo file > "$home/many"
run 1 "mv: $home/many: is a directory" mv "$home/many" "$tmp"
holds "$home/many" file
has "$tmp/many" 'back two zero '
echo 'mv: no folder was replaced or joined'

run 1 'mv: /tmp: a volume itself is not moved, only what is in it' mv /tmp "$home/x"
gone "$home/x"
has "$tmp" 'many trip '
trip_is_at "$tmp/many/back"
echo 'mv: /tmp itself stayed, with all that is in it'

# More than `filler` leaves of this user's part of /tmp.
big=0123456789abcdef
while [ ${#big} -lt 131072 ]; do
    big=$big$big
done
echo "$big" > "$home/big"
echo older > "$tmp/big"
said=$(filler)
status=$?
[ "$status" = 0 ] || fail 'filler' 'a full /tmp'
run 1 "mv: $tmp/big: no space" mv "$home/big" "$tmp/big"
holds "$home/big" "$big"
holds "$tmp/big" older
run 1 "cp: $tmp/copy: no space" cp "$home/big" "$tmp/copy"
gone "$tmp/copy"
has "$tmp" 'big many trip '
rm /tmp/fill
run 0 '' mv "$home/big" "$tmp/big"
gone "$home/big"
holds "$tmp/big" "$big"
echo 'mv: a full /tmp cost no file, and with room it went'

run 0 '' cp "$tmp/big" "$home/big"
holds "$home/big" "$big"
holds "$tmp/big" "$big"
run 0 '' cp "$home/many" "$home/big"
holds "$home/big" file
run 0 '' cp -r "$tmp/many/back" "$home/copy"
trip_is_at "$home/copy"
trip_is_at "$tmp/many/back"
run 0 '' cp "$tmp/many/two" "$tmp/many/zero" "$home/copy/empty"
has "$home/copy/empty" 'two zero '
holds "$home/copy/empty/zero" newer
echo 'cp: files and a folder were copied, and their sources stayed'

rm -r "$home" "$tmp"
