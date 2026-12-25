# `awk` on what a person asks of it, on odd input, and on what it cannot do on Sumi yet. The fude-ps
# boot runs it in Fude.
#
# The script says a line for each case that went right. The first that did not is its last: what
# awk said, what it had to say, and a line with FAILED, which fails the boot.

cd /tmp

# awk's last answer, $said with its $status, must be the status $2 and the text $3 in the case $1.
want() {
    [ "$status" = "$2" ] && [ "$said" = "$3" ] && return
    echo "status $status and said:"
    echo "$said"
    echo "wanted: status $2 and: $3"
    fail "$1"
}

fail() {
    echo "FAILED: $1"
    exit 1
}

printf 'Bakker\t12.50\nde Vries\t100\nBakker\t7.25\nJansen\t3\nde Vries\t0.75\n' > orders
said=$(awk -F'\t' '{ sum[$1] += $2 } END { for (c in sum) printf "%s %.2f\n", c, sum[c] }' orders | sort)
status=$?
want 'sums with tabs' 0 'Bakker 19.75
Jansen 3.00
de Vries 100.75'
echo 'awk: added up the orders of each customer'

awk 'BEGIN { for (i = 1; i <= 5000; i++) print "customer " i % 7 "," i ",x" }' > rows
said=$(awk -F, '{ n[$1]++; t += $2 } END { print NR, length(n), t }' rows)
status=$?
want 'rows with commas' 0 '5000 7 12502500'
said=$(printf 'a,"b, c",3\n' | awk --csv '{ print NF, $2 }')
status=$?
want 'a quoted comma' 0 '3 b, c'
echo 'awk: read 5000 rows with commas'

: > empty
said=$(awk '{ n++ } END { print n + 0 }' empty)
status=$?
want 'an empty file' 0 0
said=$(awk '{ print }' nofile 2>&1)
status=$?
[ "$status" = 2 ] && [ -n "$(echo "$said" | grep "can't open file nofile")" ] ||
    want 'a missing file' 2 "can't open file nofile"
said=$(printf 'a\377b\303 2\n' | awk '{ print length($1), $2 }')
status=$?
want 'bytes that are no text' 0 '4 2'
echo 'awk: took nothing, a missing file and bytes that are no text'

said=$(echo 'café 1.5' | LC_ALL=nl_NL.UTF-8 awk '{ print length($1), toupper($1), $2 * 2.5, 1 / 4 }')
status=$?
want 'letters and numbers' 0 '4 CAFÉ 3.75 0.25'
echo 'awk: counted letters, and a point stayed a point'

said=$(awk 'BEGIN { print "one" > "kept"; print "two" > "kept"; close("kept")
    while ((getline line < "kept") > 0) n = n line; print n }')
status=$?
want 'a file' 0 'onetwo'
echo 'awk: wrote a file and read it back'

for program in 'BEGIN { print "first"; print "x" | "sort" }' \
    'BEGIN { print "first"; "date" | getline x; print "after" }' \
    'BEGIN { print "first"; system("date"); print "after" }'; do
    said=$(awk "$program" 2> err)
    status=$?
    want "$program" 2 first
    [ -n "$(grep 'awk cannot start other programs on Sumi yet' err)" ] || fail "$program says nothing"
done
echo 'awk: said that it starts no other programs'
