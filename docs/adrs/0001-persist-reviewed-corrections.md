# Persist reviewed corrections in the project

**Accepted** for portrait review and regional patches.

A project may move to a machine without the original editing application, model or
graphics service. Repeating inference at export could change approved pixels after
an upgrade. A flattened final image would lose the candidate and editable history.

Keep the candidate original and reviewed correction as project assets. Store only
the changed rectangle for raster corrections. Acceptance creates a separate photo
whose initial revision is the candidate. Apply the correction as a native patch
with transparency outside the change, or keep the initial revision for an unchanged
review. Record the accepted revision in both cases. Older stroke reviews retain
their representation.

This costs project space and requires explicit format upgrades. Determine the minimum
reader version from all retained assets and revisions, including undo history.
Older writers could otherwise drop assets or require measurements Mini never produced.
Omit absent regional fields on legacy patches to preserve their stage keys and receipts.
See the [format table](../DESIGNS.md#generative-portrait-restoration).
