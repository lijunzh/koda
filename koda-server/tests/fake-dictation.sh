#!/bin/sh
# A stand-in for koda-dictation: it hears nothing, and says how much sound came.
# What it was told goes to the file MODEL.heard, sound as its length alone.
# A file MODEL.does changes what it does at the end of a dictation:
#   die   it ends    hang  it says nothing    error  it says that it couldn't
# With `stop` it reads no more after the first sound, and with `write` it only writes.
model=$1
sounds=0
{
  printf 'started %s\n' "$$"
  env | sed -n 's/^\([A-Za-z_][A-Za-z_0-9]*\)=.*/has \1/p'
  printf 'environment ends\n'
} >>"$model.heard"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"type":"audio"'*)
      sounds=$((sounds + 1))
      printf 'sound %s\n' "$id" >>"$model.heard"
      case "$(cat "$model.does" 2>/dev/null)" in
        stop) exec sleep 600 ;;
        write) exec yes ;;
      esac
      printf '{"type":"partial","id":%s,"settled":"so far","guess":"%s"}\n' "$id" "$sounds"
      ;;
    *'"type":"finish"'*)
      printf 'finish %s\n' "$id" >>"$model.heard"
      case "$(cat "$model.does" 2>/dev/null)" in
        die) exit 1 ;;
        hang) ;;
        error) printf '{"type":"error","id":%s}\n' "$id" ;;
        *) printf 'no line of ours\n{"type":"final","id":%s,"text":"%s sounds"}\n' "$id" "$sounds" ;;
      esac
      ;;
    *) printf '%s\n' "$line" >>"$model.heard" ;;
  esac
done
printf 'ended\n' >>"$model.heard"
