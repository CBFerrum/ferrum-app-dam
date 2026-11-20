-- The first day an asset may be used (`MediaAsset.usable_from`) is stored on every asset: an asset made before it existed
-- was usable from the day it was made. The Media User's rule reads the clock against the column, so a row left without a
-- date would vanish from their view; this runs in the release itself, once the schema sync has made the column.
-- Each statement may run again: only rows without a date are touched.
update e_media_asset set usable_from = created_at::date where usable_from is null;
