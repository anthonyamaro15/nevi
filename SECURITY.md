# Security Policy

## Supported versions

Security fixes go into the latest release. Please update to the newest version
before reporting, in case the problem is already fixed.

| Version | Supported |
|---------|-----------|
| Latest release | Yes |
| Older releases | No |

## Reporting a vulnerability

Please don't open a public issue for a security problem.

Report it privately through GitHub instead: open the
[Security tab](https://github.com/anthonyamaro15/nevi/security) and choose
**Report a vulnerability**.

It helps to include:

- your Nevi version, operating system and terminal
- the steps to reproduce it, with a sample file or project if you have one
- what an attacker could do with it

I'll reply as soon as I can, keep you posted while I work on a fix, and credit
you in the changelog unless you'd rather stay anonymous.

## What counts

Nevi opens files and projects you may not trust, so these reports are
especially useful:

- a file, file name or project that runs a command without you asking for it
- text that sends escape sequences to your terminal
- a language server, formatter or Copilot message that crashes Nevi or uses up
  memory
- saved registers, history or temporary files that other users can read

Problems in a language server, formatter or other external tool should go to
that project, unless Nevi's way of calling it causes the problem.
