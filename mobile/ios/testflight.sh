#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
: "${DEVELOPMENT_TEAM:?Set DEVELOPMENT_TEAM to the Apple Developer team ID}"
../build.sh device
archive="build/hexu-$(date +%Y%m%d-%H%M%S).xcarchive"
xcodebuild -project hexu.xcodeproj -scheme hexu -configuration Release \
    -destination 'generic/platform=iOS' -archivePath "$archive" -allowProvisioningUpdates \
    DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" archive
xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist Upload.plist \
    -allowProvisioningUpdates -exportPath build/upload
