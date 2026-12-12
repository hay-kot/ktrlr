# The terminal the UI tests drive: made-up text with every kind of glyph, a menu, and a prompt that echoes what is typed.
# Start it in a scratch core session and point the poke bridge at that session:
#   HC_SESSION=ktrlr-poke-test-ui hc run bash ios/KtrlrUITests/fixture/fixture.sh
for i in $(seq 1 150); do echo "history line $i"; done
printf 'alpha bravo charlie\n'
printf 'CJK: 日本語 中文 한국어 done\n'
printf 'emoji: 😀 🚀 ✍️ done\n'
printf 'box: ┌─┬─┐ ├─┼─┤ └─┴─┘ ╔═╗ ║ ║ ╚═╝\n'
printf 'block: █▀▄▌▐ ░▒▓ end\n'
printf '1. #88 first  2. Catalog first\n'
read -n1 choice
printf '\nchose %s\n' "$choice"
trap 'printf "winch<%s>\n" "$(stty size)"' WINCH
trap 'printf "got-int\n"' INT
while true; do
  IFS= read -r line || { [ $? -gt 128 ] && continue; break; }
  case $line in
    burst) seq 1 100000; echo BURST-DONE ;;
    size) printf 'size<%s>\n' "$(stty size)" ;;
    *) printf 'typed<%s>\n' "$line" ;;
  esac
done
