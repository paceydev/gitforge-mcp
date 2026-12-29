"""Render the tagged Cargo package as an MCP Registry entry (Python 3.11+)."""
import json
import os
from pathlib import Path
import tomllib

package = tomllib.loads(Path("Cargo.toml").read_text())["package"]
version = package["version"]
repository = package["repository"]
name = "io.github." + repository.removeprefix("https://github.com/").lower()
if os.environ["GITHUB_REF_NAME"] != "v" + version:
    raise SystemExit("Release tag must match Cargo.toml")
if f"`mcp-name: {name}`" not in Path("README.md").read_text():
    raise SystemExit("Missing registry ownership marker")
print(json.dumps({
    "$schema": "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
    "name": name,
    "title": "GitForge MCP",
    "description": "Diagnose CI and manage PRs and repository settings on Gitea, Forgejo, GitHub and GitLab.",
    "repository": {"url": repository, "source": "github"},
    "version": version,
    "packages": [{
        "registryType": "cargo",
        "identifier": package["name"],
        "version": version,
        "transport": {"type": "stdio"},
    }],
}, indent=2))
