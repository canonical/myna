#!/bin/bash
# i18n.sh - regenerate the translation templates, or check they are fresh.
#
# One .pot per translated crate, extracted from the files each crate's
# po/POTFILES.in lists. Without arguments this rewrites the committed
# templates (`make i18n`). With --check it extracts to a scratch file and diffs
# against the committed one, ignoring the creation-date header xgettext stamps
# on every run, so the static battery (`make check`) fails when a translatable
# string changed and nobody re-extracted. Nothing here runs msgmerge: the .po
# catalogs are updated by translators, not by this script. Both modes then run
# msgfmt over every committed catalog.
#
# Regenerate the templates only with the workshop's gettext
# (`workshop run myna i18n`, `make i18n`), never with the host's: a newer
# xgettext (1.0 has a Rust lexer) adds `#, rust-format` flags the workshop's
# 0.23 does not, and `--check` in CI then reports the templates stale.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# crate directory : extra --keyword flags (gettext is always a keyword)
CRATES=(
    "client/myna-desktop:--keyword=ngettext:1,2"
    "client/myna-orchestrator:--keyword=tr"
    "client/myna-config:--keyword=_ --keyword=ngettext:1,2 --keyword=pgettext:1c,2"
)

check=0
case "${1:-}" in
    "") ;;
    --check) check=1 ;;
    *) echo "usage: $0 [--check]" >&2; exit 2 ;;
esac

# gettext 0.23 has no Rust lexer, so xgettext falls back to the C one for .rs
# (and Blueprint .blp) sources: it extracts gettext("...") calls correctly (the
# committed templates are its output), but it does not know lifetimes, and
# every `'static` / `'_` is an "unterminated character constant" to it. The
# lexer is left to xgettext to pick per file rather than fixed with
# --language=C because myna-config's POTFILES.in also lists the GSettings
# schema, whose <summary> strings only the GSettings lexer finds. The two
# warnings the fallback produces are dropped; anything else it says is still
# shown. The .rs fallback goes away by itself once the workshop's gettext has
# a Rust lexer.
extract() {
    local crate=$1 keywords=$2 out=$3
    # shellcheck disable=SC2086  # keywords is a space-separated flag list
    (cd "$REPO_ROOT/$crate" && xgettext --from-code=UTF-8 --keyword=gettext $keywords \
        --add-comments=TRANSLATORS --files-from=po/POTFILES.in --output="$out" \
        2> >(grep -v -e 'unterminated character constant' \
                     -e "extension '[a-z]*' is unknown; will try C" >&2))
}

# The template minus what changes without any string changing: the creation
# date xgettext stamps on every run, and the `#: file:line` references, which
# move whenever a line is inserted above a call. Both stay in the committed
# file for translators; they just do not count as drift.
stable() {
    grep -v -e '^"POT-Creation-Date:' -e '^#:' "$1"
}

stale=0
for entry in "${CRATES[@]}"; do
    crate=${entry%%:*}
    keywords=${entry#*:}
    pot="$REPO_ROOT/$crate/po/$(basename "$crate").pot"
    if [ "$check" -eq 0 ]; then
        extract "$crate" "$keywords" "$pot"
        echo "wrote $crate/po/$(basename "$pot")"
        continue
    fi
    scratch=$(mktemp)
    extract "$crate" "$keywords" "$scratch"
    if ! diff -u --label "$crate/po/$(basename "$pot") (committed)" --label "(extracted)" \
            <(stable "$pot") <(stable "$scratch"); then
        echo "(line references and the creation date are not compared)" >&2
        stale=1
    fi
    rm -f "$scratch"
done

# The catalogs themselves arrive from translators (Weblate opens the pull
# request), so nothing here rewrites them - but a catalog that msgfmt rejects
# only fails at snap pack time, half an hour in, and the format checks catch a
# translation that dropped or reordered a %s before it reaches a user. Not
# --check: that adds --check-header, which warns about the placeholder
# Project-Id-Version msginit writes and Weblate keeps, on every catalog we have.
broken=0
for po in "$REPO_ROOT"/client/*/po/*.po; do
    [ -e "$po" ] || continue
    if ! msgfmt --check-format --check-domain -o /dev/null "$po"; then
        echo "i18n-check: ${po#"$REPO_ROOT"/} is not a usable catalog" >&2
        broken=1
    fi
done

# The staleness diff cannot see a file missing from POTFILES.in. A call counts
# outside the trailing `mod tests` block and outside `fn` signature lines, so a
# crate's own wrapper (myna-orchestrator's `pub fn tr`) is not a call.
rs_calls() {
    local file=$1 pattern=$2 body last_test_line
    if grep -qE '^mod tests\b' "$file"; then
        last_test_line=$(grep -nE '^mod tests\b' "$file" | head -1 | cut -d: -f1)
        body=$(sed -n "1,$((last_test_line - 1))p" "$file")
    else
        body=$(cat "$file")
    fi
    printf '%s\n' "$body" \
        | grep -vE '^[[:space:]]*(//|(pub(\([^)]*\))?[[:space:]]*)?(async[[:space:]]+)?(unsafe[[:space:]]+)?fn[[:space:]])' \
        | grep -qE "$pattern"
}

blp_calls() {
    grep -qE '_\(' "$1"
}

missing=0
for potfiles in "$REPO_ROOT"/client/*/po/POTFILES.in; do
    crate_dir=$(dirname "$(dirname "$potfiles")")
    crate=${crate_dir#"$REPO_ROOT"/}
    extra=""
    for entry in "${CRATES[@]}"; do
        [ "${entry%%:*}" = "$crate" ] || continue
        extra=$(echo "${entry#*:}" | { grep -oE -- '--keyword=[^[:space:]]+' || true; } | sed -E 's/--keyword=//' | paste -sd '|' -)
    done
    pattern='\b(gettext|ngettext|pgettext'
    [ -n "$extra" ] && pattern="$pattern|$extra"
    pattern="$pattern)\("

    while IFS= read -r -d '' file; do
        rel=${file#"$crate_dir"/}
        if rs_calls "$file" "$pattern" && ! grep -Fxq "$rel" "$potfiles"; then
            echo "i18n-check: $crate/$rel calls a translation function but is not listed in $crate/po/POTFILES.in" >&2
            missing=1
        fi
    done < <(find "$crate_dir/src" -name '*.rs' -not -path '*/tests/*' -print0 2>/dev/null)

    [ -d "$crate_dir/data" ] || continue
    while IFS= read -r -d '' file; do
        rel=${file#"$crate_dir"/}
        if blp_calls "$file" && ! grep -Fxq "$rel" "$potfiles"; then
            echo "i18n-check: $crate/$rel uses _() but is not listed in $crate/po/POTFILES.in" >&2
            missing=1
        fi
    done < <(find "$crate_dir/data" -name '*.blp' -print0 2>/dev/null)
done

if [ "$stale" -ne 0 ]; then
    echo "i18n-check: template(s) stale; run \`make i18n\` and commit the result" >&2
fi
if [ "$missing" -ne 0 ]; then
    echo "i18n-check: add the file(s) named above to their POTFILES.in, then run \`make i18n\`" >&2
fi
if [ "$stale" -ne 0 ] || [ "$broken" -ne 0 ] || [ "$missing" -ne 0 ]; then
    exit 1
fi
[ "$check" -eq 0 ] || echo "i18n-check: templates fresh, catalogs valid"
