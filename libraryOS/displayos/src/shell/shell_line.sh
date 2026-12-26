command_not_found_handle() {
  echo "$1: そういう命令はありません" >&2
  return 127
}
cd() {
  builtin cd "$@" 2>/dev/null && return
  local to=${*: -1} why=移れません
  if [ ! -e "$to" ]; then why=ありません; elif [ ! -d "$to" ]; then why=フォルダーではありません; fi
  echo "cd: $to: $why" >&2
  return 1
}
trap 'builtin pwd >&"$KAGIROI_FOLDER_FD"' EXIT
eval "$1"
