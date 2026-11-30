#!/bin/sh
# Rebuild everything drawn from the app's icon, assets/icon.svg:
#   assets/icon.icns                 the app's icon before macOS 26, which `npm run package` sets
#   assets/Koda.icon/Assets/paw.svg  the paw layer of its Icon Composer icon, assets/Koda.icon
#   assets/Assets.car                that icon compiled, which macOS 26 and later draw in its
#                                    shape at full size (`npm run package` adds it)
#   docs/src/assets/koda-logo.png    the logo in the README and the manual
#   docs/theme/favicon.{svg,png}     the manual's tab icon
# Needs rsvg-convert (`brew install librsvg`), macOS's iconutil, and Xcode 26 or
# later for actool. The results are committed, so a release build needs none.
set -eu
cd "$(dirname "$0")/.."
svg=assets/icon.svg
set_dir=$(mktemp -d)/icon.iconset
mkdir -p "$set_dir"
for size in 16 32 128 256 512; do
  rsvg-convert "$svg" -w "$size" -h "$size" -o "$set_dir/icon_${size}x${size}.png"
  double=$((size * 2))
  rsvg-convert "$svg" -w "$double" -h "$double" -o "$set_dir/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$set_dir" -o assets/icon.icns
rm -rf "$(dirname "$set_dir")"

# The Icon Composer icon: its fill is the tile's amber (assets/Koda.icon/icon.json), and
# its one layer the paw, on a canvas that is the whole icon, so the paw is icon.svg's
# scaled by 1024/824 (the old tile's share of its canvas).
paw=assets/Koda.icon/Assets/paw.svg
{
  printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>'
  printf '%s\n' '<!-- Built from icon.svg by scripts/make-icon.sh: the paw layer of assets/Koda.icon. -->'
  printf '%s\n' '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">'
  sed -n '/<g fill="#f8e7cb"/,/<\/g>/p' "$svg" | sed 's/scale(0.7965)/scale(0.99)/'
  printf '%s\n' '</svg>'
} > "$paw"
car_dir=$(mktemp -d)
xcrun actool assets/Koda.icon --compile "$car_dir" --app-icon Koda --include-all-app-icons \
  --output-partial-info-plist "$car_dir/partial.plist" --platform macosx --target-device mac \
  --minimum-deployment-target 26.0 --development-region en --enable-on-demand-resources NO \
  --output-format human-readable-text --errors --warnings >/dev/null
cp "$car_dir/Assets.car" assets/Assets.car
rm -rf "$car_dir"

docs=../../docs
rsvg-convert "$svg" -w 512 -h 512 -o "$docs/src/assets/koda-logo.png"
cp "$svg" "$docs/theme/favicon.svg"
rsvg-convert "$svg" -w 64 -h 64 -o "$docs/theme/favicon.png"
echo "Built assets/icon.icns, assets/Assets.car, the docs' logo and the manual's favicon."
