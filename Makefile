SHELL := /bin/bash
export MACOSX_DEPLOYMENT_TARGET := 14.0
export CLANG_MODULE_CACHE_PATH := $(CURDIR)/build/ModuleCache
TOOLROOT := $(CURDIR)/.toolchain
ifneq ($(wildcard $(TOOLROOT)/cargo/bin/cargo),)
export RUSTUP_HOME := $(TOOLROOT)/rustup
export CARGO_HOME := $(TOOLROOT)/cargo
export PATH := $(CARGO_HOME)/bin:$(PATH)
endif
# The machine-specific signing choice is private to this checkout.
SIGN_IDENTITY ?=
export SIGN_IDENTITY
SIGN_CONFIG := $(wildcard .toolchain/signing-identity)
ifneq ($(strip $(SIGN_IDENTITY)),)
.PHONY: force-sign
SIGN_CONFIG += force-sign
endif
ARCH := $(shell uname -m)
APP := build/Luma.app
BIN := $(APP)/Contents/MacOS/Luma
# Cargo tracks test modules for core-test. They are absent from the release
# archive and editing them would otherwise leave it perpetually out of date.
RUST_SRC := $(shell find crates -name '*.rs' ! -name 'tests.rs' ! -path '*/tests/*')
SWIFT_SRC := $(wildcard apps/macos/Sources/*.swift)
SWIFT_FLAGS := -swift-version 5 -target $(ARCH)-apple-macosx14.0 -O -whole-module-optimization -import-objc-header crates/luma-core/include/luma.h -framework Security
.PHONY: all macos run test ui-test core-test transfer-test windows format lint windows-lint
all: macos
macos: $(BIN)

target/release/libluma_core.a: $(RUST_SRC) Cargo.toml Cargo.lock crates/luma-core/Cargo.toml crates/luma-transfer/Cargo.toml
	env cargo build --release --locked -p luma-core

build/Luma.icns build/Luma.ico: scripts/Icon.swift assets/Luma.png
	mkdir -p build
	xcrun swift scripts/Icon.swift build

$(BIN): $(SWIFT_SRC) apps/macos/Info.plist crates/luma-core/include/luma.h target/release/libluma_core.a build/Luma.icns assets/MenuBar.svg scripts/Bundle.swift Makefile $(SIGN_CONFIG)
	xcrun swiftc $(SWIFT_FLAGS) $(SWIFT_SRC) target/release/libluma_core.a -o build/Luma
	xcrun swift scripts/Bundle.swift

run: macos
	open $(APP)

core-test:
	env cargo test --locked --workspace

transfer-test:
	env cargo test --locked -p luma-transfer -- --include-ignored --nocapture

build/Check: $(SWIFT_SRC) apps/macos/Tests/Verify.swift crates/luma-core/include/luma.h target/release/libluma_core.a build/Luma.icns Makefile
	xcrun swiftc $(filter-out -O -whole-module-optimization,$(SWIFT_FLAGS)) $(filter-out apps/macos/Sources/Entry.swift,$(SWIFT_SRC)) apps/macos/Tests/Verify.swift target/release/libluma_core.a -o build/Check

test: core-test macos build/Check
	build/Check

ui-test: build/Check
	build/Check --ui-test

windows: build/Luma.ico
	./scripts/cross-windows.sh

lint:
	env cargo fmt --all -- --check
	env cargo clippy --locked --workspace --all-targets -- -D warnings

windows-lint:
	./scripts/cross-windows.sh lint

format:
	env cargo fmt --all
