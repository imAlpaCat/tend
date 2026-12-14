# Common developer tasks for tend (https://github.com/casey/just)

default:
    @just --list

fmt:
    cargo fmt --all

lint:
    cargo fmt --all -- --check
    cargo clippy --all-targets -- -D warnings

test:
    cargo test --all-targets

build:
    cargo build --release

demo:
    cargo run -- --mock

doctor:
    cargo run -- doctor
