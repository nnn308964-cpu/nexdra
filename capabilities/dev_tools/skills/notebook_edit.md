# notebook_edit (tool version 1.x)

`notebook_edit` changes cells of a Jupyter notebook (.ipynb) and keeps the notebook's own formatting (indent 1, sorted keys).

## Input
- `path` (must end in .ipynb), `edit_mode`: `replace`, `insert` or `delete`.
- Choose the cell with `cell_id` or `cell_index` (0-based). `insert` adds the new cell after that cell, or at the top when neither is given.
- `new_source` for replace/insert; `cell_type` (`code` or `markdown`) is required for insert. A replaced code cell loses its outputs and execution count.

## Errors
An unknown cell id, an out-of-range index, or invalid notebook JSON is refused and the file is left untouched.
