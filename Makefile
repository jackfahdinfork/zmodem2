# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 Jarkko Sakkinen

PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
MANDIR ?= $(PREFIX)/share/man
INSTALL ?= install
CARGO ?= cargo
CARGO_TARGET_DIR ?= target
export CARGO CARGO_TARGET_DIR

.PHONY: all help install uninstall clean

all: ## Build both crates
	$(CARGO) build --workspace --locked

help: ## List targets
	@awk -F ':[^#]*## ?' '/^[a-z_-]+:[^#]*##/{printf "  make %-14s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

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
