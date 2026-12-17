# AI guidelines

Use whatever tools you like, AI or not. What matters is the result.

## You are responsible

Whether you wrote the code by hand or with AI, it is your code. Read it, understand it, run it, and
be ready to explain it in review. "The AI wrote it" is not an answer to a review comment.

## No AI attribution

Don't add `Co-Authored-By` lines, "Generated with ..." footers or similar AI credits to commits,
pull requests, issues or code comments. You are the author.

## Safety-critical code

Code that sends commands to the treadmill (speed, incline, start, stop, reconnect) needs a careful
human read and a test on real hardware. Passing tests alone aren't enough.

## Sources and licensing

- Contributions are GPL-3.0-or-later, see [LICENSE](LICENSE), with the permissions in
  [APP-STORE-EXCEPTION.md](APP-STORE-EXCEPTION.md). Only submit what you have the right to license that way.
- Don't submit code from decompiled or reverse-engineered apps.

## Privacy

Don't put secrets, tokens or other people's personal data into a prompt.

## Quality

- One focused change per pull request. No bulk changes from an agent.
- Check facts (FTMS behaviour, API names, device quirks) against the spec, the docs or the real
  machine, not against what a model said.
- Keep issue and pull request text short and to the point.
