#!/bin/sh
# q's stand-in for the `Session` test that runs without q. As
# `fake_q.sh script -q` it runs the script with sh, as `run_script` runs
# q. As `fake_q.sh -q` it is a driver: it replies `clean` once it reads
# the driver's last definition, then runs each `.qts.run "path";` with sh
# and replies by the script's exit status: 0 `clean`; 1 `clean` with the
# script's output as its error; 2 `dirty`; any other ends the driver.
[ "$1" = -q ] || exec sh "$1"
reply() {
    printf '\nq-test-support driver start\n%s\n%sq-test-support driver end\n' "$1" "$2"
}
while IFS= read -r line; do
    case $line in
    ".qts.reset[]"*) reply clean "" ;;
    ".qts.run \""*)
        path=${line#.qts.run \"}
        out=$(sh "${path%\";}")
        case $? in
        0) reply clean "" ;;
        1) reply clean "$out
" ;;
        2) reply dirty "" ;;
        *) exit ;;
        esac
        ;;
    esac
done
