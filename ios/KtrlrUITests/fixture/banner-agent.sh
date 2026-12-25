# A made-up agent for BannerUITests. It waits for <folder>/go-<number>, then asks its question, or ends its turn when it has none.
# Number 0 asks at once. After an answer it works on, so that no finished turn shows between the test's steps.
#   sh banner-agent.sh <folder> <number> [question] [option...]
folder=$1 number=$2
shift 2
say() { printf '\033]7501;state=%s:app=codex\033\\' "$1"; }
say working
echo "working"
while [ "$number" != 0 ] && [ ! -e "$folder/go-$number" ]; do sleep 0.2; done
if [ $# -gt 0 ]; then
  question=$1
  shift
  printf '\033[2J\033[H%s\n\n' "$question"
  at=1
  for option; do
    [ $at = 1 ] && mark='\342\235\257' || mark=' '
    printf "$mark %s. %s\n" "$at" "$option"
    at=$((at + 1))
  done
  printf '\nEnter to select\n'
  printf '\033]7501;state=blocked:app=codex:kind=question:msg=%s\033\\' "$question"
  stty -icanon -echo
  picked=$(dd bs=1 count=1 2>/dev/null)
  printf '\033[2J\033[Hchose %s\n' "$picked"
  say working
else
  echo "done"
  say idle
fi
exec sleep 100000
