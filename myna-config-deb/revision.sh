# shellcheck shell=sh
# Sourced by build-source.sh: composes the Debian revision.
#
#   deb_revision <base> <release> <tag> <n>
#
# <release> (e.g. 24.04) tags a series older than the changelog's, so it sorts
# below a newer one. <n> appends ~<tag><n>, <tag> defaulting to ppa: ~ppaN is
# the release PPA, ~edgeN the edge PPA, and 'e' < 'p' keeps an edge build of a
# tag below the release PPA's upload of it.
deb_revision() {
    revision=$1
    [ -z "$2" ] || revision="$revision~$2"
    [ -z "$4" ] || revision="$revision~${3:-ppa}$4"
    echo "$revision"
}
