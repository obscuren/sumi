# Sourced in a home while Sketch runs. Only the shell of a Suzuri window can start `open`,
# `tell` and `security` with a connection. Each other way must say so and do nothing.
rm -f refused
check() {
    if grep "^$1 has no connection to the desktop" why && ! test -s said
    then echo "ok $1 $2" >> refused
    else echo "FAILED $1 $2" >> refused
    fi
}
for line in 'open x.rs' 'tell Sketch quit' 'security apps'; do
    program=${line%% *}
    env $line > said 2> why; check $program 'by a program'
    echo "$line" > script; fude script > said 2> why; check $program 'in a script'
    $line > said 2> why & wait; check $program 'behind an &'
    only ~ -- $line > said 2> why; check $program 'with only'
    cp /bin/$program ~/copied; ~/copied ${line#* } > said 2> why; check $program 'as a copy'
done
cat refused
test "$(grep -c '^ok' refused)" = 15 && ! grep FAILED refused
