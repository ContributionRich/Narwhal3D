# Shared settings for the parity harness. Override any of these in the environment.
: "${QA_STATE:=$HOME/.cache/nw-uiqa}"                       # displays, homes, logs
: "${TODAY_SRC:=$HOME/.cache/nw-parity2/today/src}"          # READ-ONLY copy of today's app tree
: "${NATIVE_BIN:=$HOME/.cache/nw-uiqa/target-host/release/narwhal-host}"   # c-ui-all + the opt-in console echo; build with --features exact,dialogs like the release
: "${NATIVE_ENV:=$HOME/.cache/nw-ui-all/env.sh}"              # provides NW_LD for the native host
: "${MOUSE_QA:=$HOME/.cache/nw-uiqa/target/release/mouse-qa}"
: "${QA_W:=1920}" "${QA_H:=1200}"
QA_BIN=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
QA_ROOT=$(dirname "$QA_BIN")
export QA_STATE TODAY_SRC NATIVE_BIN NATIVE_ENV MOUSE_QA QA_W QA_H QA_BIN QA_ROOT
