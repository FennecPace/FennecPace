# Contributing

Thanks for wanting to help. Bug reports, ideas, docs and code are all welcome.

## Issues

- Search existing issues first.
- For bugs, say what you did, what you expected and what happened. Include your platform and the
  treadmill make and model.
- If you own a treadmill, tell us what it reports over FTMS. Results from real machines help a lot.
- For feature ideas, describe the problem you want solved, not only the solution.
- Add a screenshot, photo or mock-up if you can. A rough sketch is fine, it often says more than a
  paragraph.

## Pull requests

1. For anything bigger than a small fix, open an issue first so we can agree on the approach.
2. Fork the repo and branch from `main`.
3. Keep each pull request to one change.
4. Make sure the project builds and the tests pass. Add tests for new behaviour.
5. Describe what changed, why, and how you tested it. Add screenshots for UI changes.

Commit messages are short and plain: a summary line in the imperative ("Fix speed ramp rounding"),
and a body if the why isn't obvious.

## Safety-critical code

Anything that sends commands to the belt (speed, incline, start, stop, reconnect handling) must
follow the safety rules in the [README](README.md). Test it on a real treadmill, or say clearly that
you couldn't.

## Language

Code, comments, docs, commits and issues are in English.

## License

FennecPace is licensed under GPL-3.0-or-later with the additional permissions in
[APP-STORE-EXCEPTION.md](APP-STORE-EXCEPTION.md). By contributing, you agree that your work is released
under the same license, including those permissions, and you confirm that you have the right to do so.
You keep your copyright.

Don't add code or libraries under the GPL, LGPL or AGPL from other projects without asking first: their
authors have not granted the exception, so they could block an iOS version.

## AI tools

See [AI_GUIDELINES.md](AI_GUIDELINES.md).

## Be kind

Be respectful and assume good intent. Disagree with ideas, not people. Review feedback is about the
code.
