#!/usr/bin/env bash
# Build the basemap directory the server hands to the maps: the whole world up
# to BASEMAP_MAXZOOM, plus the fonts and icons its labels need.
#
# Zoom 6 is about 45 MB. Each further level is three to four times larger.
set -euo pipefail

out="${1:-basemap}"
maxzoom="${BASEMAP_MAXZOOM:-6}"
assets_ref="028c18f713baecad011301ff7a69acc39bcc2ae7"

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

# Daily builds are only kept for about a week, so take the newest one there is.
build=""
for age in 0 1 2 3 4 5 6; do
  day="$(date -u -d "-${age} days" +%Y%m%d 2>/dev/null || date -u -v "-${age}d" +%Y%m%d)"
  url="https://build.protomaps.com/${day}.pmtiles"
  if curl --fail --silent --head --max-time 20 --output /dev/null "${url}"; then
    build="${url}"
    break
  fi
done
if [[ -z "${build}" ]]; then
  echo "no basemap build from the last week was found" >&2
  exit 1
fi

echo "extracting ${build} up to zoom ${maxzoom}"
pmtiles extract "${build}" "${work}/basemap.pmtiles" --maxzoom="${maxzoom}"

mkdir "${work}/assets"
curl --fail --silent --show-error --location --max-time 120 \
  "https://github.com/protomaps/basemaps-assets/archive/${assets_ref}.tar.gz" |
  tar xz -C "${work}/assets" --strip-components=1

mkdir -p "${out}/sprites"
mv "${work}/basemap.pmtiles" "${out}/basemap.pmtiles"
rm -rf "${out:?}/fonts" "${out:?}/sprites/v4"
mv "${work}/assets/fonts" "${out}/fonts"
mv "${work}/assets/sprites/v4" "${out}/sprites/v4"
du -sh "${out}"
