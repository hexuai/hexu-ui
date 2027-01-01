apps=$1
desktop_id=hexu.desktop
paseo=x-scheme-handler/paseo

# Read the current association before refreshing the cache, which can change inferred defaults.
if command -v xdg-mime >/dev/null 2>&1; then
    if ! current=$(xdg-mime query default "$paseo") ||
        { [ -n "$current" ] && [ "$current" != "$desktop_id" ]; }; then
        paseo=
    fi
fi

update-desktop-database "$apps" 2>/dev/null || true
command -v xdg-mime >/dev/null 2>&1 || exit 0
mkdir -p "${XDG_CONFIG_HOME:-${HOME}/.config}" || exit 1
for mime in x-scheme-handler/hexu $paseo; do
    xdg-mime default "$desktop_id" "$mime"
done
