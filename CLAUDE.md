@AGENTS.md

## Claude Code

- Project skills live in `.claude/skills/`: `review-changes`, `explore-codebase`,
  `debug-issue` and `refactor-safely`. Each one drives Code Review Graph.
- `.mcp.json` starts the Code Review Graph MCP server for this checkout.
  Hooks in `.claude/settings.json` refresh the graph after edits.
