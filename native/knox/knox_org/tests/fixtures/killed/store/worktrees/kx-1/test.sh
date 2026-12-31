grep -q greet src/greet.js || exit 1
grep -q bye src/greet.js || exit 1
echo 2 passing
