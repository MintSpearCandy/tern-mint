# Custom tools on Windows

Right-click **+** and choose **Custom tool**, or search for it in the
command palette. Search saved names, groups and filenames. Choose the
line counter for a bundled example. To inspect your own tool, select
**Choose JSON** and browse to a trusted v1 definition.
The Surface kit includes the format guide in `tools/mint/blocks/README.md`.

## Save a tool

Check the file, action names, programs and argument templates. Edit the
display name and group, then add the tool to the library. The file stays in
place. Removing an entry only removes its reference. A saved reference has
no execution authority.

For a project tool, first bind this session under [Projects and tasks](projects.md).
Choose the project when saving. Only the bound project and global tools
appear in this session. A global and a project entry can share the same name.
Project scope controls discovery. It does not sandbox a program or change
the tool's working directory.

## Import an existing list

Choose **Import tools** and select a local manifest. For example, copy
`example.json` and `count_lines.py` from the Surface kit’s `tools/mint/blocks`
together into an `inspect` subdirectory. Save this file beside the directory.

```json
{
  "tools": [
    {"scope": "global", "group": "Files", "file": "inspect/example.json"}
  ]
}
```

For a project item, use `"scope": "project"` with a matching `"session"`
in the item. Include the original `projects` list in the same manifest.
Import the project first. A session name alone cannot establish its identity.
The review requires the same source and root and rejects ambiguous matches.
Select rows explicitly. The preview leaves missing files and duplicates out
of the selection. Imports neither run scripts nor rewrite the source files.

## Run an action

The desktop kit needs Surface support, uv and an installed Python 3.11 or
later. Local definitions start read-only. To run one, review the actions
and allow execution for this block. Open the block, review the selected
arguments and resolved command, then press **Run**. New instances ask
again. After changing the definition or its Python files, reopen the review.

The library checks the definition and Python file digests before opening.
The runner also checks resolved paths and file metadata before starting.
Imported dependencies, executable contents and input data remain outside
these checks. Use trusted tools and PATH entries. Programs run with your
privileges. Avoid secrets in arguments or output.

See [terminal snippets](snippets.md) for the separate terminal automation workflow.
