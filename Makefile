# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen

PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
MANDIR ?= $(PREFIX)/share/man
INSTALL ?= install
CARGO ?= cargo
CARGO_ZIGBUILD ?= cargo-zigbuild
ZIG ?= zig
CONTAINER ?= $(if $(filter Darwin,$(shell uname -s)),container,docker)
PLATFORMS ?=
CARGO_TARGET_DIR ?= target
export CARGO CARGO_ZIGBUILD ZIG CONTAINER PLATFORMS CI_PACKAGE CI_WINDOWS CARGO_TARGET_DIR VERSION

.PHONY: all help check test ci clippy format docs package publish release update install uninstall clean

all: ## Build both crates
	$(CARGO) build --workspace --locked

help: ## List targets
	@awk -F ':[^#]*## ?' '/^[a-z_-]+:[^#]*##/{printf "  make %-14s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: ## Check all targets and the no_std library
	$(CARGO) check --workspace --locked --all-targets
	$(CARGO) check --locked -p zmodem2 --no-default-features --lib

clippy: ## Lint the workspace with and without std
	$(CARGO) clippy --locked --workspace --all-targets -- -D warnings
	$(CARGO) clippy --locked -p zmodem2 --no-default-features --lib -- -D warnings

format: ## Format Rust sources
	$(CARGO) fmt --all

test: ## Run workspace tests and repeat library tests without std
	$(CARGO) test --workspace --locked --lib --bins --tests
	$(CARGO) test --locked -p zmodem2 --no-default-features --lib

docs: ## Build Rust documentation and run examples
	RUSTDOCFLAGS="$$RUSTDOCFLAGS -D warnings" $(CARGO) doc --locked --workspace --no-deps
	$(CARGO) test --workspace --locked --doc
	$(CARGO) test --locked -p zmodem2 --no-default-features --doc

ci: ## Run CI locally, including packages with CI_PACKAGE=1
	./scripts/ci.sh

package: ## Build selected release packages from a clean HEAD
	./scripts/package.sh

publish: ## Publish verified packages for the signed tag at HEAD
	./scripts/publish.sh

release: ## Prepare and sign the next release (VERSION=x.y.z)
	./scripts/release.sh "$$VERSION"

update: ## Update Cargo.lock
	$(CARGO) update

install: ## Install rz2, sz2 and their manuals
	$(CARGO) build --locked --release -p lrzsz2 --bins
	$(INSTALL) -d "$(DESTDIR)$(BINDIR)" "$(DESTDIR)$(MANDIR)/man1"
	$(INSTALL) -m 755 "$(CARGO_TARGET_DIR)/release/rz2" "$(CARGO_TARGET_DIR)/release/sz2" "$(DESTDIR)$(BINDIR)/"
	$(INSTALL) -m 644 man/man1/rz2.1 man/man1/sz2.1 "$(DESTDIR)$(MANDIR)/man1/"

uninstall: ## Remove the installed binaries and manuals
	$(RM) "$(DESTDIR)$(BINDIR)/rz2" "$(DESTDIR)$(BINDIR)/sz2"
	$(RM) "$(DESTDIR)$(MANDIR)/man1/rz2.1" "$(DESTDIR)$(MANDIR)/man1/sz2.1"

clean: ## Remove build outputs
	$(CARGO) clean
