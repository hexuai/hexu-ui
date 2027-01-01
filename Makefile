# hexu-ui standalone build and packaging targets.
.DEFAULT_GOAL := release

ROOT := $(abspath $(dir $(lastword $(MAKEFILE_LIST))))
BUILD_DIR := $(ROOT)/builds
DIST_DIR := $(ROOT)/dist
CARGO ?= cargo
ZIG ?= zig
PYTHON ?= python3
SHA256SUM := $(if $(shell command -v sha256sum 2>/dev/null),sha256sum,shasum -a 256)

UNAME_S := $(shell uname -s)
UNAME_M := $(shell uname -m)
ifeq ($(UNAME_S),Linux)
  ifeq ($(UNAME_M),x86_64)
    HOST_TARGET := x86_64-linux-gnu
    HOST_NAME := linux-x64
  else ifeq ($(UNAME_M),aarch64)
    HOST_TARGET := aarch64-linux-gnu
    HOST_NAME := linux-arm64
  else ifeq ($(UNAME_M),arm64)
    HOST_TARGET := aarch64-linux-gnu
    HOST_NAME := linux-arm64
  endif
else ifeq ($(UNAME_S),Darwin)
  ifeq ($(UNAME_M),arm64)
    HOST_TARGET := aarch64-apple-darwin
    HOST_NAME := darwin-arm64
  else ifeq ($(UNAME_M),x86_64)
    HOST_TARGET := x86_64-apple-darwin
    HOST_NAME := darwin-x64
  endif
else ifneq ($(filter Windows_NT MINGW% MSYS%,$(UNAME_S)),)
  HOST_TARGET := x86_64-windows-gnu
  HOST_NAME := windows-x64
  EXE := .exe
endif
EXE ?=

HEXU_UI_TARGET ?= $(BUILD_DIR)/hexu-ui-target
HEXU_UI_GHOSTTY_REVISION := 83fb95624b0439ee660c2679b43b38c8b63769cd
HEXU_UI_GHOSTTY_SOURCE ?= $(BUILD_DIR)/ghostty-$(HEXU_UI_GHOSTTY_REVISION)
HEXU_UI_GHOSTTY_DIR ?= ghostty-vt
HEXU_UI_GHOSTTY_PREFIX ?= $(BUILD_DIR)/$(HEXU_UI_GHOSTTY_DIR)
HEXU_UI_ZIG_TARGET ?= $(if $(filter Linux,$(UNAME_S)),$(HOST_TARGET).2.28)$(if $(EXE),x86_64-windows-msvc)

ifeq ($(UNAME_S),Linux)
  HEXU_UI_RUST_TARGET := $(subst -linux-,-unknown-linux-,$(HOST_TARGET))
  HEXU_UI_ZIG_CC := $(ROOT)/scripts/zig-cc.sh
  HEXU_UI_CARGO_ENV := ZIG="$(ZIG)" ZIG_TARGET="$(HEXU_UI_ZIG_TARGET)" \
    CC_$(subst -,_,$(HEXU_UI_RUST_TARGET))="$(HEXU_UI_ZIG_CC)" \
    CARGO_TARGET_$(shell echo "$(HEXU_UI_RUST_TARGET)" | tr a-z- A-Z_)_LINKER="$(HEXU_UI_ZIG_CC)"
  HEXU_UI_CARGO_TARGET := --target $(HEXU_UI_RUST_TARGET)
else ifneq ($(EXE),)
  HEXU_UI_RUST_TARGET := x86_64-pc-windows-msvc
  HEXU_UI_CARGO_ENV := CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
  HEXU_UI_CARGO_TARGET := --target $(HEXU_UI_RUST_TARGET)
endif

HEXU_UI_CODEGEN_UNITS ?= $(or $(CARGO_PROFILE_RELEASE_CODEGEN_UNITS),$(shell nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo "$${NUMBER_OF_PROCESSORS:-16}"))
HEXU_UI_CARGO_ENV += CARGO_PROFILE_RELEASE_CODEGEN_UNITS="$(HEXU_UI_CODEGEN_UNITS)"

.PHONY: help ghostty release check web web-check wire-check tree dist appimage flatpak dmg exe cross-windows clean

help:
	@echo "make ghostty        build pinned libghostty-vt static library"
	@echo "make release        build portable hexu-ui binary (HEXU_UI_PGO=1 for PGO)"
	@echo "make check          run desktop and mobile Rust test suites"
	@echo "make web            build WebAssembly browser bundle"
	@echo "make web-check      run WebAssembly host unit tests"
	@echo "make dist           stage portable binary and .sha256 in dist/"
	@echo "make appimage       build Linux AppImage in dist/"
	@echo "make flatpak        build Linux Flatpak bundle in dist/"
	@echo "make dmg            build universal macOS DMG in dist/"
	@echo "make exe            stage Windows release .exe in dist/"
	@echo "make cross-windows  cross-compile Windows x64 MSVC binary on Linux"

HEXU_UI_GHOSTTY_BUILT := $(HEXU_UI_GHOSTTY_PREFIX)/.built-$(HEXU_UI_GHOSTTY_REVISION)-$(or $(HEXU_UI_ZIG_TARGET),native)
ghostty: $(if $(filter file,$(origin HEXU_UI_GHOSTTY_PREFIX)),$(HEXU_UI_GHOSTTY_BUILT),$(HEXU_UI_GHOSTTY_PREFIX)/lib/$(if $(EXE),ghostty-vt-static.lib,libghostty-vt.a))

$(HEXU_UI_GHOSTTY_SOURCE)/.ready:
	mkdir -p "$(HEXU_UI_GHOSTTY_SOURCE)"
	git -C "$(HEXU_UI_GHOSTTY_SOURCE)" init -q
	git -C "$(HEXU_UI_GHOSTTY_SOURCE)" fetch --depth 1 https://github.com/ghostty-org/ghostty.git "$(HEXU_UI_GHOSTTY_REVISION)"
	git -C "$(HEXU_UI_GHOSTTY_SOURCE)" checkout --detach FETCH_HEAD
	touch "$@"

$(HEXU_UI_GHOSTTY_BUILT):
	$(MAKE) "$(HEXU_UI_GHOSTTY_SOURCE)/.ready"
	cd "$(HEXU_UI_GHOSTTY_SOURCE)" && bash "$(ROOT)/deps/ghostty/prefetch-arocc.sh" "$(ZIG)"
	cd "$(HEXU_UI_GHOSTTY_SOURCE)" && $(ZIG) build -Demit-lib-vt=true -Doptimize=ReleaseFast \
	  $(addprefix -Dtarget=,$(HEXU_UI_ZIG_TARGET)) --prefix "$(HEXU_UI_GHOSTTY_PREFIX)"
	rm -f "$(HEXU_UI_GHOSTTY_PREFIX)"/.built-*
	touch "$@"

ifeq ($(HOST_NAME),linux-x64)
  HEXU_UI_PARTS := $(BUILD_DIR)/hexu-ui-parts
  HEXU_UI_PARTS_LIST := $(ROOT)/linux/parts.sha256
  HEXU_UI_CARGO_ENV += HEXU_UI_KEYBOARD_LIBRARIES="$(HEXU_UI_PARTS)/usr/lib/x86_64-linux-gnu"
$(HEXU_UI_PARTS)/.ready: $(HEXU_UI_PARTS_LIST)
	rm -rf "$(HEXU_UI_PARTS)"
	mkdir -p "$(HEXU_UI_PARTS)"
	@set -eu; cd "$(HEXU_UI_PARTS)"; while read -r sum url; do \
	  file=$$(basename "$$url"); \
	  curl -fsSL --retry 3 "$$url" -o "$$file"; \
	  printf '%s  %s\n' "$$sum" "$$file" | $(SHA256SUM) -c -; \
	  case "$$file" in *.deb) ar p "$$file" data.tar.xz | tar -xJ ;; esac; \
	done < "$(HEXU_UI_PARTS_LIST)"
	touch "$@"
endif

HEXU_UI_BUILD = $(if $(HEXU_UI_PGO),CARGO="$(CARGO)" bun "$(ROOT)/scripts/hexu-ui-pgo.ts" "$(HEXU_UI_TARGET)",$(CARGO) build --release --locked $(HEXU_UI_CARGO_TARGET))
release: ghostty $(addsuffix /.ready,$(HEXU_UI_PARTS))
	mkdir -p "$(BUILD_DIR)/hexu-ui"
	$(PYTHON) scripts/hexu-ui-licenses.py "$(ROOT)/deps/ghostty/LICENSE" \
	  $(foreach name,libxkbcommon0 libxcb-xkb1,$(HEXU_UI_PARTS:%="%/usr/share/doc/$(name)/copyright")) > "$(BUILD_DIR)/hexu-ui/hexu-ui-licenses.new"
	cd "$(BUILD_DIR)/hexu-ui" && { cmp -s hexu-ui-licenses.new hexu-ui-licenses.txt || cp hexu-ui-licenses.new hexu-ui-licenses.txt; }
	rm "$(BUILD_DIR)/hexu-ui/hexu-ui-licenses.new"
	HEXU_UI_GHOSTTY_PREFIX="$(HEXU_UI_GHOSTTY_PREFIX)" CARGO_TARGET_DIR="$(HEXU_UI_TARGET)" $(HEXU_UI_CARGO_ENV) \
	  HEXU_UI_LICENSES="$(BUILD_DIR)/hexu-ui/hexu-ui-licenses.txt" $(HEXU_UI_BUILD)
	cp "$(HEXU_UI_TARGET)/$(HEXU_UI_RUST_TARGET)/release/hexu-ui$(EXE)" "$(ROOT)/assets/hexu.desktop" "$(BUILD_DIR)/hexu-ui/"
	cp "$(ROOT)/assets/icons/512x512/hexu.png" "$(BUILD_DIR)/hexu-ui/"

check: ghostty
	HEXU_UI_GHOSTTY_PREFIX="$(HEXU_UI_GHOSTTY_PREFIX)" CARGO_TARGET_DIR="$(HEXU_UI_TARGET)" $(CARGO) test --locked
	cd "$(ROOT)/mobile" && CARGO_TARGET_DIR="$(HEXU_UI_TARGET)/mobile" $(CARGO) test --locked

web:
	CARGO_TARGET_DIR="$(HEXU_UI_TARGET)/web" bun "$(ROOT)/web/build.ts" --out "$(BUILD_DIR)/hexu-ui-web"

web-check:
	CARGO_TARGET_DIR="$(HEXU_UI_TARGET)/web" $(CARGO) test --locked web::

TP_WIRE_DIR := $(BUILD_DIR)/tp-wire
wire-check: ghostty
	rm -rf "$(TP_WIRE_DIR)"
	bun scripts/tp-wire-fixture.ts write "$(TP_WIRE_DIR)"
	HEXU_UI_GHOSTTY_PREFIX="$(HEXU_UI_GHOSTTY_PREFIX)" CARGO_TARGET_DIR="$(HEXU_UI_TARGET)" \
	  TP1_FIXTURE_IN="$(TP_WIRE_DIR)/tp1.bin" TP3_FIXTURE_IN="$(TP_WIRE_DIR)/tp3.bin" \
	  TP1_C2S_OUT="$(TP_WIRE_DIR)/tp1-c2s.bin" TP3_C2S_OUT="$(TP_WIRE_DIR)/tp3-c2s.bin" $(CARGO) test --locked turbopaseo::
	bun scripts/tp-wire-fixture.ts read "$(TP_WIRE_DIR)"

HEXU_UI_TREE := $(BUILD_DIR)/hexu-ui/tree
tree: release
	rm -rf "$(HEXU_UI_TREE)"
	install -Dm755 "$(BUILD_DIR)/hexu-ui/hexu-ui" -t "$(HEXU_UI_TREE)/bin"
	install -Dm644 "$(ROOT)/assets/hexu.desktop" -t "$(HEXU_UI_TREE)/share/applications"
	install -Dm644 "$(BUILD_DIR)/hexu-ui/hexu-ui-licenses.txt" -t "$(HEXU_UI_TREE)/share/licenses/hexu-ui"
	@set -eu; for size in 16 32 48 64 128 256 512; do \
	  install -Dm644 "$(ROOT)/assets/icons/$${size}x$$size/hexu.png" \
	    -t "$(HEXU_UI_TREE)/share/icons/hicolor/$${size}x$$size/apps"; \
	done

HEXU_UI_PACKAGE = $(DIST_DIR)/hexu-ui-$(HOST_NAME)
define sha256_beside
	cd "$(DIST_DIR)" && $(SHA256SUM) "$(notdir $(1))" > "$(notdir $(1)).sha256"
endef

appimage: tree
	@test "$(HOST_NAME)" = linux-x64 || { echo "AppImage is for linux-x64 only"; exit 1; }
	@mkdir -p "$(DIST_DIR)"
	@set -eu; stage=$$(mktemp -d "$(BUILD_DIR)/hexu-ui/AppDir.XXXXXX"); trap 'rm -rf "$$stage" "$$stage.squashfs"' EXIT; \
	  chmod 755 "$$stage"; \
	  cp -a "$(HEXU_UI_TREE)" "$$stage/usr"; \
	  cp "$$stage/usr/share/applications/hexu.desktop" "$$stage/"; \
	  cp "$$stage/usr/share/icons/hicolor/256x256/apps/hexu.png" "$$stage/"; \
	  ln -s hexu.png "$$stage/.DirIcon"; \
	  ln -s usr/bin/hexu-ui "$$stage/AppRun"; \
	  mksquashfs "$$stage" "$$stage.squashfs" -root-owned -noappend -comp zstd -b 1M -quiet -no-progress; \
	  cat "$(HEXU_UI_PARTS)/runtime-x86_64" "$$stage.squashfs" > "$(HEXU_UI_PACKAGE).AppImage"
	chmod 755 "$(HEXU_UI_PACKAGE).AppImage"
	$(call sha256_beside,$(HEXU_UI_PACKAGE).AppImage)

flatpak: tree
	@mkdir -p "$(DIST_DIR)"
	flatpak-builder --force-clean --disable-rofiles-fuse --default-branch=stable --state-dir="$(BUILD_DIR)/flatpak/state" \
	  --repo="$(BUILD_DIR)/flatpak/repo" "$(BUILD_DIR)/flatpak/app" "$(ROOT)/linux/ai.hexu.app.yml"
	flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
	  "$(BUILD_DIR)/flatpak/repo" "$(HEXU_UI_PACKAGE).flatpak" ai.hexu.app stable
	$(call sha256_beside,$(HEXU_UI_PACKAGE).flatpak)

dmg: HEXU_UI_PACKAGE = $(DIST_DIR)/hexu-ui-macos
dmg:
	@mkdir -p "$(DIST_DIR)"
	HEXU_UI_PROFILE=release HEXU_UI_ARCHS="arm64 x86_64" CARGO_TARGET_DIR="$(HEXU_UI_TARGET)" "$(ROOT)/macos/build.sh"
	@set -eu; stage=$$(mktemp -d); trap 'rm -rf "$$stage"' EXIT; \
	  cp -R "$(HEXU_UI_TARGET)/release/hexu.app" "$$stage/"; \
	  ln -s /Applications "$$stage/Applications"; \
	  for try in 1 2 3; do \
	    hdiutil create -ov -volname hexu -srcfolder "$$stage" -format ULFO "$(HEXU_UI_PACKAGE).dmg" && break; \
	    test $$try -lt 3; sleep 5; \
	  done
	$(call sha256_beside,$(HEXU_UI_PACKAGE).dmg)

dist: release
	@mkdir -p "$(DIST_DIR)"
	cp "$(BUILD_DIR)/hexu-ui/hexu-ui" "$(HEXU_UI_PACKAGE)"
	$(call sha256_beside,$(HEXU_UI_PACKAGE))

exe: release
	@test -n "$(EXE)" || { echo "the .exe is built on Windows only"; exit 1; }
	@mkdir -p "$(DIST_DIR)"
	cp "$(BUILD_DIR)/hexu-ui/hexu-ui.exe" "$(HEXU_UI_PACKAGE).exe"
	cp "$(BUILD_DIR)/hexu-ui/hexu-ui-licenses.txt" "$(HEXU_UI_PACKAGE)-licenses.txt"
	$(call sha256_beside,$(HEXU_UI_PACKAGE).exe)

cross-windows:
	CARGO_TARGET_DIR="$(HEXU_UI_TARGET)" $(CARGO) xwin build --release --locked --target x86_64-pc-windows-msvc --bin hexu-ui
	mkdir -p "$(DIST_DIR)"
	cp "$(HEXU_UI_TARGET)/x86_64-pc-windows-msvc/release/hexu-ui.exe" "$(DIST_DIR)/hexu-ui-windows-x64.exe"
	bash scripts/ci-verify-cross.sh x86_64-pc-windows-msvc "$(DIST_DIR)/hexu-ui-windows-x64.exe" gui
	$(call sha256_beside,$(DIST_DIR)/hexu-ui-windows-x64.exe)

clean:
	rm -rf "$(BUILD_DIR)" "$(DIST_DIR)"
