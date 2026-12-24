# Sourced by the setup scripts in scripts/drive/ before their first request:
#   . "$(dirname "${BASH_SOURCE[0]}")/lib-dev-only.sh"; dev_only TOKEN_FILE BASE
# dev_only returns only when BASE is the dev instance TOKEN_FILE belongs to; otherwise it prints one
# sentence and exits 1. It decides from its arguments and local files alone and sends no request:
# - BASE is http://<host>:<port>, and its port is never 8001 (production's default port), on any host
#   and however the number is written;
# - TOKEN_FILE is <dir>.token, as scripts/dev-copy.sh start writes it, and <dir> is neither production's
#   data dir nor inside it, under any of its names (the rule of scripts/dev-copy.sh: LMGW_PROD_DIR,
#   $XDG_DATA_HOME/lmgw, ~/.local/share/lmgw for $HOME and for the home the password database names);
# - <dir>/dev-copy.env is there (scripts/dev-copy.sh copy and fresh write it; copy refuses an address
#   on one of production's ports), and BASE's host:port is the address it records (LMGW_DEV_COPY_ADDR),
#   spelled the same way.
# An instance of scripts/dev-instance.sh, or a copy made before dev-copy.env recorded its address, is
# refused: make one with scripts/dev-copy.sh copy or fresh. It also unsets the proxy variables, so the
# script's curl goes to BASE itself.

dev_only() {
    local token_file="$1" base="$2" hp host port dir p made_for home_prod pw_home xdg_prod="" prod
    _dev_only_refuse() { echo "refusing to write to $base: $1" >&2; exit 1; }
    case "$base" in http://*) ;; *) _dev_only_refuse "a dev instance answers on http://<host>:<port>" ;; esac
    hp="${base#http://}"
    hp="${hp%%/*}"
    host="${hp%:*}" port="${hp##*:}"
    case "$port" in '' | *[!0-9]*) _dev_only_refuse "it names no port" ;; esac
    [ "$host" != "$hp" ] || _dev_only_refuse "it names no port"
    [ "$((10#$port))" != 8001 ] || _dev_only_refuse "port 8001 is production's, on any host"
    case "$token_file" in
    *.token) ;;
    *) _dev_only_refuse "the token file $token_file is not a dev instance's <dir>.token (scripts/dev-copy.sh start writes it)" ;;
    esac
    dir="$(realpath -m "${token_file%.token}")"
    home_prod="$(realpath -m "$HOME/.local/share/lmgw")"
    pw_home="$(getent passwd "$(id -u)" | cut -d: -f6 || true)"
    [ -n "$pw_home" ] || _dev_only_refuse "the password database names no home for this account"
    pw_home="$(realpath -m "$pw_home/.local/share/lmgw")"
    [ -n "${XDG_DATA_HOME:-}" ] && xdg_prod="$(realpath -m "$XDG_DATA_HOME/lmgw")"
    prod="$(realpath -m "${LMGW_PROD_DIR:-${xdg_prod:-$home_prod}}")"
    for p in "$prod" "$home_prod" "$pw_home" "$xdg_prod"; do
        if [ -n "$p" ]; then
            case "$dir/" in "$p"/*) _dev_only_refuse "$token_file belongs to production's data dir" ;; esac
        fi
    done
    [ -f "$dir/dev-copy.env" ] \
        || _dev_only_refuse "$dir has no dev-copy.env, so it is no instance scripts/dev-copy.sh copy or fresh made"
    made_for="$(sed -n 's/^LMGW_DEV_COPY_ADDR=//p' "$dir/dev-copy.env")"
    [ -n "$made_for" ] \
        || _dev_only_refuse "$dir/dev-copy.env records no address (a copy made before it did): copy again"
    [ "$hp" = "$made_for" ] || _dev_only_refuse "the dev instance at $dir is on $made_for, not $hp"
    unset http_proxy HTTP_PROXY all_proxy ALL_PROXY
}
