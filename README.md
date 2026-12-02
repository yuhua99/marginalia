<h1 align="center">marginalia</h1>

<p align="center"><em>Review code changes in the terminal and discuss them with agents.</em></p>

## Install

```sh
git clone https://github.com/yuhua99/marginalia.git
cd marginalia
cargo install --path crates/mrg
```

Install the skill:

```sh
npx skills add yuhua99/marginalia
```

## Usage

In your agent:

```
/human-review review latest 3 commits
```

Works best inside herdr/rex/tmux: the review opens in a new tab and the agent replies in each thread you write. Elsewhere, the agent prints a command for you to run.

Run `mrg` to pick an open pull / merge request to review; needs [`gh`](https://cli.github.com) or [`glab`](https://gitlab.com/gitlab-org/cli).

## Development

Run clippy before each commit:

```sh
git config core.hooksPath .githooks
```

## Acknowledgements

Inspired by [tuicr](https://github.com/agavra/tuicr).
