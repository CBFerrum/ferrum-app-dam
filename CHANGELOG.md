# Changelog

## 0.13.0

Package `dam` 0.1.13. Needs Drive 0.27 (its file results, `drive.drive_derivative_request`). Two hidden fields on an asset (`file_text`, `rendition_source`); no new table.

- **Pictures and words come from Drive.** An asset's thumbnail, its preview and the words inside its file are asked of Drive, once for each version of the file, and kept as Drive says they are ready. Drive makes them in a confined helper with a time limit, so DAM no longer decodes any picture or draws any PDF itself (the preview is now 1600 pixels on its longest side, never made larger; a thumbnail stays 320). The asset's size in pixels, its EXIF and XMP are still read by DAM, from the file's header and metadata.
- **Words inside files are searched.** PDFs, Word, Excel and PowerPoint files and plain text give their words to the asset (200,000 characters at most), found by the library's search and by agents, only by someone who may see the asset.
- **What an operator sets.** An installation without Drive's helper sandbox (`/run/ferrum/helper-sandbox`) makes no new thumbnails, previews or words: each asset says so ("file helpers are not configured on this installation") and keeps what it had. Assets made before keep their pictures until their file changes. Set the sandbox as Drive's README says to have them made.
- Drive busy (10,000 results waiting) leaves an asset for the next round untouched.

## 0.12.0

Needs the platform with dashboards (Studio, S8). The app now ships a dashboard, "Digital assets usage": number cards for downloads through links, live links, usages this month, assets on the web and rights ending in 30 days, and charts of usages by channel and by month, downloads by recipient and rights ending by month. It is shared with Brand Manager, Media Contributor and Media User; each person sees only the figures of what they may read. Package `dam` 0.1.12. No database change.

## 0.11.1

The app now says what an agent's calls are (AG-4). Approving, submitting or publishing an asset, sharing a collection, creating a share link, and changing an asset's licence, licensor, usage dates, territories or release stay a person's decision; archiving an asset and stopping a share link are destructive. The table `dam_web_view` is listed as plain. Package `dam` 0.1.11. No code or database change.

## 0.11.0

Package `dam` 0.1.10. A new table (`dam_web_view`) and new entities and fields; existing assets keep working. Needs the platform's portal roles (S4-P4).

- **An asset on the web.** Use on the Web (`publish_web`) records a Web usage for a placement and gives its address, `/api/site/{workspace}/dam/w/{usage}`. The address serves the version approved to anyone while the asset stays approved and within its days (kept an hour by caches, so an ended right stops showing within it), only for kinds a page shows by itself (never a page or an SVG), and counts each answer for its day. Publishing the same placement again gives the same usage. Deleting the usage stops its address; a Brand Manager may now delete usages.
- **Partners.** A collection lists the addresses of agencies and partners. The new Brand Partner role (portal, given by an administrator) sees the collections that name its holder and the approved assets in them, and no other; the people in the workspace who keep or approved an asset, its rights contact, the review note and the people its file shows are in a permission group (`staff`) the role does not read, and the other roles do. A data request by a partner's address finds and clears it from collections.

## 0.10.0

Package `dam` 0.1.9. Needs Drive 0.21. New entities and fields: existing assets keep working.

- **DAM asks Drive through the gate.** Drive's facts, spaces and item information are read through operations Drive declares (`uses`), not by SQL. An asset can only be made of a file its maker may open there. Drive's events are heard: a new version of the file sends the asset back to review and a late or repeated event never goes backwards; a deleted file marks the asset.
- **Rights-ending and expired messages.** Digital Assets Settings holds the days before the last day that the asset's contact and its collection's owner are told (30 unless changed, 0 for none); they are always told when it has expired. Each asset is told of once for the day it ends.
- **Collections inside collections.** A collection has a parent; a collection is never inside itself, nesting stops at nine levels, and each asset knows the path of its collection so everything below one is found in one filter. Moving a collection moves what is below it.
- **A vocabulary of tags.** Tags are records with synonyms; a file's keywords that match a tag or one of its synonyms become that tag; renaming a tag renames it on every asset.
- **Share a collection, or a selection, by one link.** At `/api/site/{workspace}/dam/set/{token}`: a page of what is approved and within its rights, a thumbnail and a download for each asset, each download counted under a lock so two at once never pass the limit, and the first download of an asset through a link recorded once as a use. Editorial-only assets are left out of links for advertising and social. A link holds 201 assets at most when it is a selection.
- **Bulk add from Drive.** Add up to 200 files to a collection at once with defaults for rights and tags and, for each file, a row of its own (a mapping file read in the Add page). Each file not added says why; a file already an asset is refused unless its row allows it.
- **Look-alikes.** Each picture's thumbnail gets a small perceptual hash; Find Look-Alikes lists the assets the caller may see that differ in few bits, and a new picture notes the nearest one it looks like. A note, never a refusal.
- **A first day of use (embargo).** An asset has Usable From; before it only a Brand Manager sees it, and it is not served, shared or used. Older assets appear to Media Users as the upgrade's backfill (`asset_usable_from`) completes.
- **Previews follow the rights.** The preview route serves only what is approved within its days and from its first day, to the people who may see it; a contributor is still served their own draft.
- **The library page** at `/dam/library`: search, filters for licence, kind and status that show how many assets each option holds, the tree of collections, tags, sorting, assets that look like another, selecting assets to share by one link, and saved searches (yours, kept in your preferences, or the team's, shared as views of the asset list).
- **Contacts named by a personal-data request** include an asset's rights contact.

No new dependency. `ui/dist` rebuilt.

## 0.9.1

Package `dam` 0.1.2.

- **Search reads what an asset says.** The asset list's search, the bar's and an agent's find an asset by its tags, description, licensor and what its file says (title, caption, keywords, creator, people, place), not by its title only.
- **The same file twice is refused**, naming the asset that has it (only to someone who may read that asset), unless Allow Duplicate is ticked. A courtesy, not a key: two saves in the same second may both pass. Re-saved or resized copies are not yet found.

- **Every visible action carries a contract** (submit, approve, send back, archive, share outside, stop a link), so an agent finds them and knows what each does.

A new field (Allow Duplicate) and an index on the file's digest; existing assets are not re-checked.

## 0.9.0

Needs Ferrum 0.4.0 (apps' upkeep runs one workspace at a time, on whichever replica is free).

- **Upkeep is one workspace's.** `maintenance(k, tenant)` and `maintenance_on(k, tenant, today)` expire or send back approved assets and make renditions for the workspace the platform hands them; the list of workspaces and the installation check are the platform's.

No database or interface change.

## 0.8.11

Server only. Needs the same platform as 0.8.10. No database change, no interface change.

- **A licence runs out on the workspace's day.** The upkeep expired approved assets past their licence's last day on
  the UTC day, the same for every workspace: east of UTC an asset stayed usable for the first hours of the day after
  its last day, west of UTC it was expired in the evening of its last day. Each workspace is now worked on its own day.

## 0.8.10

Needs the same platform as 0.8.9. No database change. Interface only, `ui/dist` rebuilt with Ferrum-Frontend `06bd1a2`.

- The two routes to the screens apps no longer have (`apps/:app/settings`, `x/:app/:page`) are gone.
- The page starts through the frontend's `mountApp`, which keeps lists fresh for 30 seconds (Digital Assets said 5); the
  interface lint has no baseline file any more.

## 0.8.9

Rebuilt with Ferrum-Frontend 9e7190c, the design system as tuned after the landed build was reviewed. The left menu's icons are chosen so that none repeats on more than three rows and each fits its row; their drawings load beside the first page instead of inside it, so the page starts lighter; a row that scrolls sideways fades at the edge where there is more, in every browser and with reduced motion; a printed record leaves out empty fields and keeps its totals with the table; menus and popovers sit inside the page's landmarks for assistive technology; a selection bar folds what does not fit into More on a narrow screen. Nothing else changes.

## 0.8.8

The interface follows the upgraded design system, rebuilt with Ferrum-Frontend 76c4fad. Text uses the kit's type roles (nothing under 12px) and controls its height tokens; loading shows skeletons shaped like what is coming; empty, no matches, denied, offline and failed are told apart; status colours come from stored state ids. The interface check now runs the UI lint against an empty baseline. The home is rebuilt on the kit's work-home pattern: one page title, the main action as a button, queues with their counts, status at its natural width; its other own pages follow the same anatomy.

## 0.8.7

People shown in a file come up in personal-data requests by name (Ferrum's closure review, FEO-016). A media asset's People Shown In The File (from its XMP) is declared as a name field, so a request that gives a person's name lists the files showing them under "possibly theirs", for a person to judge: a name alone never erases anything. Needs Ferrum cf642d9 or later, which matches a name within a list.

## 0.8.6

Rebuilt with Ferrum-Frontend 43d7779: the names of its models, fields and manifest in Arabic and Hindi (123 each in ui/src/locales/names, which the platform serves to every page of the workspace, so a record's labels, the launcher and the bar read in the person's language), and the sentences its pages still showed in English (split around a link or a figure, built in code from a template or word by word) whole and translated (18 words each in ui/src/locales). Translated by the model, to be reviewed by native speakers.

## 0.8.5

Rebuilt with Ferrum-Frontend 046a3a2: the sentences its pages built in code (counts, dates, what a toast or a screen reader says) go through t() too, as whole sentences where code chose a word, and carry built-in Arabic and Hindi (18 words each in ui/src/locales, translated by the model and to be reviewed by native speakers).

## 0.8.4

The assistant knows what its records mean in its pages (contributes.shell.assistant): their states, what counts and where figures come from, with questions it suggests asking there.

## 0.8.3

Rebuilt with Ferrum-Frontend 389b2af: its own words carry built-in Arabic and Hindi (18 words each, ui/src/locales, translated by the model and to be reviewed by native speakers), fetched for the page's language only. The labels it keeps in objects, its dialogs, its page titles and the words it keeps in variables go through t() as well, and the names and sizes it shows as they are keep their order right to left. Its pages are drawn once their words are in, and its entry carries only the parts of the kit it uses.

## 0.8.2

Rebuilt with Ferrum-Frontend 1f5981d: an action's link, code or token shown once is kept in a dialog to copy, and on a page that reads right to left, English left untranslated keeps its own order. Its own words go through the kit's t() (17 places), so a workspace's own words for its language reach them, and Admin, Interface words lists them under it (dist/words.json).

## 0.8.1

Rebuilt with Ferrum-Frontend 8a1c2e7: a workspace's own words for its interface (Admin, Interface words) reach its pages as they load; an attachment field that holds a picture shows it; and a value another record already has is said so, where the form said the record had been changed by someone else.

## 0.8.0

A shared link may carry a watermark: words drawn across a picture it downloads, such as Preview or
the name it is for (Share It Outside → Watermark, 60 letters at most). They are white with a dark
edge, partly see-through, repeated on a slant over the whole picture, set in Helvetica by hayro
(already here for PDFs' first pages). A picture shared so never goes out unmarked: one that cannot
be read is refused. It is turned the way the camera was held first, and its EXIF goes no further,
where it was taken among it. Other files go as they are; letters outside Latin-1 show as `?`.

## 0.7.0

A PDF's renditions are its first page. The page is drawn on white with hayro, a PDF rasterizer in
pure Rust (Apache-2.0 or MIT; its standard fonts are PDFium's, BSD-3-Clause). The thumbnail is 320
pixels on the page's longest side and the preview 1280, made again for each new version and seen
by whoever sees the asset. An encrypted PDF, or one that cannot be read, keeps a note saying so.
A video's frame still has none: the server carries no video decoder.

## 0.6.4

Rebuilt with Ferrum-Frontend 9d80f4f: right to left, its pages mirror as they read (icons that point along the line, margins and alignment by the line's start and end, arrow keys along it), and the records pages' words are in Arabic and Hindi.

## 0.6.3

Rebuilt with Ferrum-Frontend 204b713: a new record's box whose default is 1 shows ticked, as it is saved.

## 0.6.2

Rebuilt with Ferrum-Frontend 6cfda39: an action's dialog says every refusal, the errors on what the action made (another record's rows) among them, and an action with parameters and a confirmation asks once.

## 0.6.1

Rebuilt with Ferrum-Frontend b39fffb: its pages show times on a person's own clock when they chose one on their Account page, while today and due dates stay on the workspace's day. Its pages count today on the workspace's day, not UTC's, so the day's figures are right in the evening west of Greenwich and the early morning east of it.

## 0.6.0

The people and the place a file shows, and its licence (FERRUM-ECOSYSTEM-012).

- **Place Shown In The File:** from XMP's IPTC Extension Location Shown (sub-location, city,
  province or state, country), or else IPTC Core's location fields, or a JPEG's IPTC record (92, 90,
  95, 101). The location created, where it was taken, is never read.
- **People Shown In The File:** from XMP's IPTC Extension Person In Image. An asset whose file names
  people it shows is approved only once their releases are held (Releases Held).
- **Usage Terms** and **Licence In The File:** from XMP rights (`xmpRights:UsageTerms`, and
  `xmpRights:WebStatement` when it is a web address).
- Read as before: as text, never run, made again for each new version.

## 0.5.0

Files seen whole, and documents' first pages (FERRUM-ECOSYSTEM-012).

- **Seen whole.** Each asset opens on a page of its own, at `/dam/view/{asset}`: a video or a sound
  plays, a PDF reads and a picture shows, from the file as it stands. The library's titles open it,
  and it links to the record and what may be done with it.
- **The preview route.** `GET /api/app/dam/preview/{asset}` answers the current version's file to
  whoever may see the asset, read with their own rights, for the kinds a page shows by itself: PDF,
  MP4, WebM, Ogg and QuickTime video, common audio, and PNG, JPEG, GIF, WebP and AVIF pictures.
  Never HTML or SVG, which could run in the workspace's pages. It is shown inline, never cached,
  and read as its type only.
- **Documents' first pages.** An office document that carries a picture of its first page (ODF
  always does; Word, Excel and PowerPoint files when saved with one) gets its thumbnail and preview
  from it. Its size in pixels is not claimed: the picture is not the document.

## 0.4.0

What files say of themselves beyond EXIF (FERRUM-ECOSYSTEM-012).

- **XMP** from any file, whether a photo, a PDF or an office document: its title (the default
  language's), caption, creators, credit line, copyright and keywords.
- **IPTC** from a JPEG's Photoshop segment: the title, caption, by-line, credit, copyright notice and
  keywords, read as UTF-8 or else Latin-1. XMP is read first, and IPTC says only what it leaves
  unsaid.
- The asset keeps Title, Caption and Keywords In The File. Its creator and copyright come from EXIF
  first, then XMP or IPTC. Its keywords become its tags when it has none.
- Every file up to 50 MB is read for this, not only images; renditions are still made of images
  alone. Read as text and never run, with no new dependency.

## 0.3.1

Rebuilt with Ferrum-Frontend d350579: its pages show times on the workspace's clock, naming the zone when it is not the browser's, a draft numbered on submit is headed as a draft, and a record of an app that is not installed says so.

## 0.3.0

Shared outside the workspace (FERRUM-ECOSYSTEM-012).

- **Share It Outside:** a Brand Manager shares an approved asset with someone, for a use within its
  rights (an editorial-only asset never to sell), until a day no later than its last, for up to
  1,000 downloads (20 unless set). The link is shown once, and only its digest is kept. The share
  is recorded as a use of the asset.
- **The link:** at `/api/site/{workspace}/dam/s/{token}`, it gives the version approved, as the
  stored file, with nothing to cache or index. It works only while it is not stopped, its day has
  not passed and its downloads last (counted under a lock, so two at once never pass them), and
  the asset stays approved with that version and within its days. Otherwise it answers as an
  unknown link does. Stop It ends a link.
- **Personal data:** requests reach who keeps a collection, approves, uses and shares an asset.

## 0.2.1

Rebuilt with Ferrum-Frontend 20d08e5: a record page reads an empty number or check as the server does, so an action whose condition needs one shows, and a workspace's settings open as their one record.

## 0.2.0

Renditions, and what a file says of itself (FERRUM-ECOSYSTEM-012).

- Each round, upkeep looks at up to 10 assets whose file changed since they were last looked at
  (new assets and new versions). An image gets a thumbnail (320 pixels on its longest side) and a
  preview (1280 at most), turned the way the camera was held. They are JPEG, or PNG when the image
  has transparency. They are stored with the asset, so whoever can see the asset can see them.
  The renditions of the version before are removed.
- Its size in pixels, when it was taken (in the camera's own time), the camera, and the creator
  and copyright its EXIF names are kept on the asset, and assets can be found by them. Where it was
  taken is never kept; the asset says only that the file records it.
- A file that is not an image, an image over 40 megapixels or 50 MB, and a file that cannot be
  read as an image each keep a note saying why there are no renditions.
- The library shows thumbnails, and marks approved photos that record where they were taken.
- Rebuilt with Ferrum-Frontend 7cebd29.

## 0.1.4

Rebuilt with Ferrum-Frontend ae13c69: in a workflow state that names what may change, the other fields show read-only, and the fields the state needs show required.

## 0.1.3

Rebuilt with Ferrum-Frontend daeadda: after an action runs, a record page shows what the action said it did rather than only that it is done.

## 0.1.2

Rebuilt with Ferrum-Frontend 89b7cc7: a field's label names its control for assistive technology, and a record whose title is a link shows that record's title, not its id.

## 0.1.1

- Its roles are Media Contributor and Media User: Asset User was also a fixed-assets role, and roles
  of one name share their rights.

## 0.1.0

Digital asset management on Drive (FERRUM-ECOSYSTEM-012).

- Assets as Drive files, their type, size and digest read from the file.
- Rights: licences with their licensor and last day, Creative Commons credits, editorial-only,
  releases and territories.
- Approval by a Brand Manager of the file's version; a new version back to review.
- Usages only of the approved version, within the rights; editorial-only assets not used to sell.
- Expiry past the last day; collections.
- Its own interface at `/dam/`: the library.
