.PHONY: docs test build check package hooks
export PATH := $(HOME)/.cargo/bin:$(PATH)
CARGO ?= $(if $(wildcard $(HOME)/.cargo/bin/cargo),$(HOME)/.cargo/bin/cargo,cargo)
export MACOSX_DEPLOYMENT_TARGET := 13.0

docs:
	python3 -B scripts/check_docs.py
	python3 -B -m unittest discover -s scripts -p 'test_*.py' -v

test: build
	$(CARGO) test --locked
	python3 -B scripts/ai_usage_e2e.py target/debug/AIUsage
	./scripts/selftest.sh

build:
	$(CARGO) build --locked

check: docs test

package:
	./scripts/build-app.sh

hooks:
	git config core.hooksPath .githooks
