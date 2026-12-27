<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/kotoyose-mark-dark.svg">
    <img alt="Kotoyose" src="assets/brand/kotoyose-mark-light.svg" width="96">
  </picture>
</p>

<h1 align="center">Kotoyose</h1>

<p align="center"><strong>Every AI CLI you use, with your skills and MCP servers, in one chat. On your own machines.</strong></p>

<p align="center">
  <a href="https://github.com/waigoma-labs/kotoyose/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/waigoma-labs/kotoyose?style=flat-square"></a>
  <a href="https://github.com/waigoma-labs/kotoyose/actions/workflows/public-ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/waigoma-labs/kotoyose/public-ci.yml?branch=main&style=flat-square&label=ci"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square"></a>
</p>

<p align="center"><a href="README.md">日本語</a> | English</p>

<p align="center">
  <img alt="One chat hands work to three models on Linux and Windows; a phone shows the approval request" src="docs/images/chat.webp" width="900">
  <br>
  <sub>Left: handing work to three models on Linux and Windows. Right: resumed when they finished, now waiting for approval on a phone.</sub>
</p>

Kotoyose is a self-hosted server that puts the official AI CLIs (Claude Code, Codex, Grok Build, Antigravity, Cursor) and any OpenAI-compatible endpoint behind one web chat and one API.
Keep using each CLI's own login, subscriptions included. No terminal to leave open, and no setting up skills and MCP servers again for every CLI.

Intro video (1:27, in Japanese):

https://github.com/user-attachments/assets/a4189e99-e0af-464f-827a-c97a5d1cea21

Guide video (6:51, in Japanese):

https://github.com/user-attachments/assets/b4ac6b46-d748-4781-8412-662f4cb34210

## Highlights

- **One chat for every model.** Pick the model, folder, machine and approval level per conversation. Close the browser and the work goes on.
- **Set up skills, prompts and MCP servers once.** Bundle them into a toolset and use it with any CLI.
- **Agents that hand work to other agents.** An agent can split work across other models and machines, and resumes with the results when they finish.
- **Your other machines too.** Add a Windows or Linux PC as a Child to use its CLIs and folders, over mTLS.
- **From your phone.** Install the chat on your home screen, get notified, and answer approvals (needs an HTTPS URL, for example through Tailscale).
- **An OpenAI-compatible API.** Point existing clients at `/v1/chat/completions` and call an Alias, your own mix of model and tools, by its `model` name.
- **Easy to run.** Rust binaries with the web UI built in. Kotoyose itself needs no Node or Python.

## Quickstart

You need a Linux x64 or Windows 11 x64 machine with at least one AI CLI (Claude Code, Codex, …) installed. Other PCs can join later as a Child.

**Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/waigoma-labs/kotoyose/main/scripts/get.sh | bash
```

It ends by printing the address of the Console, a user name and a password. Open it, and the first-run guide takes you through the CLI login, a folder and notifications to your first chat. There is no config file to write.

It does not use `sudo` and installs under your home folder only.

**Windows**

Download `Kotoyose-Setup-<version>.exe` from the [latest release](https://github.com/waigoma-labs/kotoyose/releases/latest), open it and choose `Run Kotoyose on this PC (Host)`. It needs no administrator rights. It ends by opening the same first-run guide. By default only this PC can open it.

Conversations are kept in an SQLite file; you can switch to PostgreSQL later in Settings.

In the [usage guide](docs/usage-guide.md) (Japanese): add a Child, install the Windows desktop app, install by hand, build from source.

## Security

**By default, an agent has the same access to your machine as the user running Kotoyose.**
Approval settings are not a sandbox. For untrusted input or code, use isolated execution (`isolated`, Linux only, needs `bwrap`). It separates files, credentials and processes, but still shares the network.

Read [SECURITY.md](SECURITY.md) before exposing the server (Host), and use it to report vulnerabilities privately.

## Documentation

[Usage guide](docs/usage-guide.md) · [Adding a provider](docs/adding-a-provider.md) · [Roadmap](docs/ROADMAP.md) · [Changelog](CHANGELOG.md)

Most documents are in Japanese for now.

## Contributing

Bug reports and ideas are welcome, in English or Japanese.
Send bug fixes, documentation and small improvements as a pull request right away. For new features and large changes, open an issue first.
AI-assisted work is fine if you understand it and have tested it. See [CONTRIBUTING.en.md](CONTRIBUTING.en.md) and the [AI policy](AI_POLICY.md#english).

## License

[Apache-2.0](LICENSE)
