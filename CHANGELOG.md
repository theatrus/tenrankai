# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

- Show the right year in the footer. It ignored leap years, so since December 18 it has said 2027.
- Apply a folder's access restrictions to its subfolders, as documented. A subfolder of a private folder was public unless it had `[permissions]` of its own.
- Keep folders that a user may not view out of gallery listings, folder previews, and the gallery preview, which gave away their names and file names.
- Delete the captions, tags and other details of an image or video with it. They stayed, and kept its folder from being deleted. Such leftovers no longer keep a folder from being deleted.
- Delete the resized copies of an image when it is deleted, moved, or replaced by an upload. They stayed available at their old address, and an upload with the same name showed the old image.
- Make a folder's preview image again when its images change, and leave hidden images out of it. A deleted, moved or hidden image could stay in the preview.
- Show the images in a folder's preview image when the gallery is in S3. It was blank.
- Send email through any SMTP server with `provider = "smtp"`.
- Call a site by its `site_title` in login, invitation and sharing emails. They used the name of its configuration directory, such as "default".
- Leave images in folders that a user may not view out of the image count of the folders above them.
- Link each tag to a page with all images in the gallery that have it. It leaves out images and folders that a user may not view.
- Show images with an AI keyword on tag pages too, to people with `can_see_ai_analysis` in the folder, and link the keywords on an image page.
- Add the `can_see_tags` permission, which shows tags and their pages to visitors. Nobody has it by default except owners.
- Store tags in lower case, without spaces around them or repeats, also when they are set through the API.
- Show a new title or description of an image as soon as it is saved. After going to the image with the arrows, the page kept showing the old one for up to a minute.
- Edit the description of an image without its title in it. Saving it again repeated the title in the description.
- Add the gallery setting `find_duplicates`, which looks for images that are in the gallery more than once. A new admin page shows them side by side, to keep them all or to delete some after moving their captions, tags and comments to the one that stays.
- Add the gallery setting `show_raw`, which shows ARW, CR2, CRW and DNG files that have no image with the same name. They appear with the JPEG preview inside them, so without later edits. Downloading the file still needs `can_download_raw`. A folder can have its own `show_raw` in `_folder.md`, for the folders below it too.
- Add the setting `edited_view`, for a gallery or in the `_folder.md` of a folder, which lets people switch between all photos and the edited ones. A photo is edited if it has Lightroom or Camera Raw changes, in its XMP file or inside it, or if a photo editor saved it.
- Add the setting `link_exports`, for a gallery or in the `_folder.md` of a folder, which finds edited images in other folders that were made from a RAW file, by the file name, the camera and the second of the capture. The RAW file then appears with its edited version instead of the preview inside it, and the pages of both link to each other. People only see this if they may view both folders.
- Add the setting `apply_raw_edits`, for a gallery or in the `_folder.md` of a folder, which applies the Lightroom or Camera Raw settings in the XMP file of a RAW file to the preview inside it: exposure, contrast, highlights, shadows, whites, blacks, vibrance, saturation, black and white, crop and rotation. The page of the image says that the colors are approximate. White balance, tone curves, masks and other local changes are left out, and so are DNG files.
- Add a `[raw_processor]` section to `config.toml` for a program that makes pictures of RAW files, RawTherapee or another one, and the setting `raw_processor` for a gallery or folder that uses it. The server makes a picture of each edited RAW file in the background, one at a time, and shows the preview until then. `raw_processor_cameras` limits this to some cameras.
- Add the gallery setting `hide_faces`, which covers the faces in all images of a gallery. A folder can have its own `hide_faces` in `_folder.md`, for the folders below it too. The server finds them itself, with a small model that comes with it. Owners can see the originals and correct each image on its page, and `check_first` shows an image only after an owner has checked it.
- Add the gallery setting `search`, which adds a search box to the pages of a gallery. It finds images by tag, AI keyword, caption, file name and folder title, and only by what the person may see. In a folder it searches that folder and the ones below it. The results say how many matches there are and in which folders.
- Search by type with `type:gif`, `type:raw`, `type:video`, `type:animated` and so on, alone or beside other words.
- Show TIFF files, with 8, 16 or 32 bits per channel. They were left out of the gallery. Where a TIFF file has the same name as a JPEG or another image, that image is shown and the TIFF file is one of its versions. The server reads a large TIFF file in parts, so it needs little memory for it. Uploads can be TIFF files too.
- Show a Live Photo from an iPhone as one photo, with a button on its page that plays the clip. The clip was a video of its own beside the photo. It is hidden, moved, copied, renamed and deleted together with the photo.
- Rename an image in a folder's edit mode. Its versions, its RAW file, and its captions, tags and comments get the new name too.
- Move and rename folders in edit mode, alone or together with images. Before a folder moves to where more people could see it, where its faces are no longer covered, or where images show that no owner has checked, it asks.
- Finish what a restart interrupts: moving and renaming folders, and moving, copying, renaming and deleting images. The server writes down what it has to do before it starts, in a `__unfinished` folder in the gallery's source directory, and goes on with it after the next start.
- Finish moving, copying, renaming and deleting images when the browser is closed before the end.
- Hide a hidden image in the new folder before it is moved there. It could be seen until all images were moved, and stayed so if the server stopped in between.
- Go on tagging new images after a restart. The server forgot which ones were still waiting.
- Keep uploads whole when the server stops while it saves a part. The file could end up damaged, or never get its place when the last part was already there. The page now tries again for about a minute, long enough for a restart.
- Leave out the "Edit" button in empty folders, where it does nothing. In folders that only have subfolders, it now selects those.
- Add `[image_tagger]`, which finds keywords for images with a model that runs in the server, instead of OpenAI. No image leaves the server. It tags new images as soon as they are in the gallery.
- Add `tenrankai tag-server`, which only tags images, for galleries on servers with too little memory for the model. They reach it through the new section `[image_analysis]`, which also works with other servers that speak OpenAI's Responses API.
- Make a JPEG of RAW, HEIC and AVIF files before the image analysis, which couldn't read them.
- Keep the AI alt-text of an image when a new analysis gives none.
- Escape the data in gallery and image pages, so that a tag or comment can't run a script in them.
- Keep all settings of a folder when the admin area changes one of them.
- Close a folder to visitors when its `_folder.md` has an error, and log the error. The server ignored such a file.
- Close posts to visitors when the `_folder.md` next to them has an error, and log the error. The server ignored such a file.
- Apply the `[permissions]` in the `_folder.md` of a gallery's top folder to that folder too. They only counted for the folders below it.
- Hide all versions and the RAW file of a hidden image, also from metadata, comments, previews and downloads. A new version of a hidden image was shown.
- Hide the copy of a hidden image too.
- Move and copy the versions in `__versions` along with an image. They stayed behind.
- Rename a folder through the admin API. It left the folder as it was, but could move files with the same names out of the gallery's top folder.
- Never replace a file when an image is moved or copied and the storage can't say whether one is there.
- Draw the `copyright_holder` on images when the static files are in S3 or outside the server's working directory. It was left out without a warning. Images already in the cache stay as they are until they are made again: `tenrankai cache invalidate -g main --size medium`.
- Read roles without a `name`: the key of their table is their name.
- Serve only images and videos at image addresses, and give an error when an image can't be resized.
- Read an image again on a rescan only when it or a sidecar has changed. An image with a sidecar newer than itself was read in full on every rescan.
- Process images at the same time only if there is enough memory for them. Several requests for very large images could use it up. The setting `memory_budget_fraction` in `[server]` says how much of the free memory they may take (0.5 by default).
- Resize images with `fast_image_resize`, which is about ten times faster and needs less memory: about 700 MB less for the tiles of a 93-megapixel image.
- Load only the images near the screen in an album. All of them loaded at once, which left most of a large album blank for minutes.
- Find an image by its address without searching the whole gallery, and number the images of a gallery with unique IDs without comparing each to all others.
- Leave files whose name starts with a dot out of the metadata scan, such as the `._` files that macOS makes.
- Wrap the buttons above an album when they do not fit. The last ones ran off the page.
- Update the Cargo and npm dependencies to their latest versions, including webauthn-rs 0.6, seiza 0.73 and resvg 0.51.
- Build with Rust 1.101.0.
- Make the "New" menu of an album readable in dark mode. It was light gray on white.
- Remember that an image was analyzed when the model finds no keywords. Every background run analyzed it again.
- Analyze each image once, also with `image_indexing = "unique_id"` or `"sequence"` and for versions of an image. This goes for the "analyze" buttons too. `analyze-images` and `clear-analysis` work again, and `analyze-images` leaves out videos.
- Never use the label of an image as its filename. With `image_indexing = "unique_id"` or `"sequence"`, sorting by hand saved an order that matched no files, and the previews on the home page gave away the filenames.
- Fix sorting by hand: dragging an image did not always move it, and a folder inside another folder showed no images to sort.
- Show the edges of an image in the zoom circle too. The circle was cut off at the edge of the image, and a strip along each side never came into view.
- Keep the text of the "Download" button on an image page, and of a selected filter, readable under the mouse. The "Download" button's text got the color of the button itself.
- Play animated GIF and WebP images on their own page. Album pages keep showing their first frame, now with how long the animation takes. They stay still where faces are hidden, because only the first frame is checked for faces.
- Let only the browser, not a proxy or CDN, cache what a signed-in person gets.
- Prepare videos that use the full color range, such as clips from recent iPhones. They showed as "Unavailable". The server prepares all videos once more after this update.

## [0.2.1] - 2026-12-08

- Refresh Cargo dependencies within the existing version ranges, including OpenSSL and reqwest.
- Refresh the frontend and admin npm dependencies, including React and Vite.
- Fix publication of versioned multi-architecture Docker images on Git tags.

[Compare with v0.2.0](https://github.com/theatrus/tenrankai/compare/v0.2.0...v0.2.1)

## [0.2.0] - 2026-12-07

### Galleries and media

- Mix photos and videos in a gallery with poster thumbnails, filters, inline playback, and permission-aware downloads. Video preparation runs in the background and can be enabled per gallery.
- Preserve HDR JPEG gain maps in resized previews and zoom tiles. Browsers receive AVIF when supported and gain-map JPEG otherwise. HEIC sources can also preserve their gain maps when converted to AVIF.
- Choose masonry or square layouts with responsive column limits. On phones, browse neighboring images with a swipe and zoom in place.
- Plate-solve astrophotography with Seiza and display object and transient overlays on gallery images and post embeds.

### Site management

- Manage galleries, users, uploads, metadata, and themes through the web admin.
- Configure multiple sites in one instance and use local or S3-backed storage for media and site content.
- Sign in with passkeys or email links. Set folder-level access and permissions for metadata, previews, and original downloads.
- Publish Markdown posts with categories, RSS feeds, social previews, and gallery embeds. Tenrankai generates per-site sitemaps for public content.

### Upgrading from 0.1.x

- Back up your configuration and user data. Start from the shipped `config.example.toml` and `config.d.example/` and move gallery, posts, template, and static-path settings into the per-site files in ConfigStorage.
- Deploy the templates and static assets from the same release as the binary. The archives include both.
- Linux binaries target Ubuntu 24.04 x86-64 and require the system OpenSSL and libheif runtime libraries. The macOS archive targets Apple silicon and uses Homebrew libheif. The Windows x86-64 build omits AVIF and HEIF support.
- Install FFmpeg and FFprobe before enabling gallery video on a native install. The Docker image includes both.

[Compare with v0.1.2](https://github.com/theatrus/tenrankai/compare/v0.1.2...v0.2.0)

## Earlier development notes for this release

### Added
- **Automatic `sitemap.xml`**: Generated per site at `/sitemap.xml` covering all publicly visible resources
  - Includes static pages (`pages/*.html.liquid`), publicly viewable gallery folders and image detail pages, and posts
  - Respects per-folder permissions — folders requiring authentication (and their images) are excluded; hidden folders are never listed
  - Splits into a `<sitemapindex>` with `/sitemap/<chunk>.xml` files when the URL count exceeds the 50,000-per-file limit
  - Result is cached per site (rebuilt at most every 5 minutes) so crawler traffic doesn't re-walk the gallery tree on every request
  - `robots.txt` now advertises the sitemap location when `base_url` is configured

- **Pluggable Storage Abstraction**: Full S3 support for all storage operations
  - Unified `Storage` trait with async read, write, list, delete, and metadata operations
  - Filesystem backend (default) and S3 backend with presigned URL support
  - URL-based configuration: `s3://bucket/prefix?region=us-west-2`
  - `SyncStorageAdapter` bridges async storage to sync contexts for image processing
  - `SyncStorageReader` implements `Read + Seek` with range-based seeking for S3
  - Components with S3 support: galleries, caches, templates, posts, static files
  - Signed URL redirects for direct S3 downloads (reduces server bandwidth)
  - Hybrid configurations: local source with S3 cache for optimal performance

- **MetadataStorage System**: Pluggable storage for image sidecar files
  - LRU cache with configurable size and TTL for metadata
  - Supports `.md` (markdown with TOML frontmatter) and `.toml` formats
  - Automatic cache invalidation based on file modification time
  - Migrated all sidecar reads to use the new abstraction

- **Gallery Preview Improvements**: Better variety and correct URL handling
  - Randomized preview cache seeding for image variety across restarts
  - Fixed anchor tags to use url_id instead of filename (unique_id mode)
  - Fixed parent_path in preview API responses

- **AVIF Browser Fallback**: AVIF sources can now be served as WebP or JPEG for browsers without AVIF support
  - Original AVIF images are always served as AVIF (preserving HDR and gain maps)
  - Resized images fall back to WebP or JPEG when browser doesn't support AVIF
  - Automatic format negotiation based on Accept headers
  - Helps ensure compatibility while maintaining AVIF as primary format

- **AVIF Container Parsing Module**: Refactored AVIF container parsing into separate module
  - New `avif_container.rs` module for ISOBMFF box parsing
  - Cleaner separation of concerns between decoding and container inspection
  - Support for extracting ICC profiles and dimensions without full decode

- **Build Dependencies**: CI/CD now installs required AVIF build dependencies
  - nasm, ninja, meson, and cmake installed on all platforms
  - Ensures reliable builds across Ubuntu, macOS, and Windows

### Changed
- **AVIF Code Simplifications**: Streamlined AVIF implementation
  - Simplified error handling by removing verbose error code mapping
  - Extracted helper functions for fraction conversions
  - Added `browser_supports_avif()` utility function
  - Improved code organization and reduced duplication

### Breaking Changes
- **Copyright Watermark Configuration**: Moved copyright holder configuration from global `[app]` section to per-gallery basis
  - Remove `copyright_holder` from `[app]` section in config.toml
  - Add `copyright_holder` to each `[[galleries]]` section that needs watermarking
  - This allows different copyright holders for different galleries (e.g., personal vs. portfolio)
  - Gallery struct no longer requires AppConfig parameter in constructor

### Changed
- **Image Processing Refactoring**: Reorganized image processing into focused submodules
  - Created separate modules for each image format (JPEG, PNG, WebP)
  - Extracted ICC profile handling into dedicated module
  - Separated resize logic from serving logic
  - Moved cache pregeneration methods to cache module where they belong
  - Reduced method sizes and improved code organization

### Added
- **Cascading Static Directories**: Support for multiple static file directories with precedence ordering
  - Configure multiple directories in `[static_files]` section: `directories = ["static-custom", "static"]`
  - Files in earlier directories override files in later directories
  - Backward compatible with single directory configuration
  - All components (favicon, robots.txt, template engine) support cascading directories

- **Null Email Provider**: Development/testing email provider that logs emails instead of sending them
  - Configure with `provider = "null"` in email configuration
  - Perfect for local development and testing environments
  - Logs full email content including recipients, subject, and body preview

- **WebAuthn/Passkey Support**: Modern passwordless authentication with biometric login
  - Secure passkey registration and authentication
  - Biometric authentication support (fingerprint, face recognition, hardware keys)
  - Cross-device passkey synchronization
  - Fallback to email-based login when WebAuthn unavailable
  - Multiple passkeys per user account

- **User Profile Page**: New centralized account management interface at `/_login/profile`
  - View username and email address
  - Manage registered passkeys (remove, view creation dates)
  - Link to enroll new passkeys
  - Logout functionality
  - Accessible from user menu in navigation

- **Gallery Access Control**: Role-based folder-level permissions
  - Configure `[permissions]` section in `_folder.md` TOML for folder-specific access
  - `public_role = "none"` to require authentication for a folder
  - Define custom roles with fine-grained permissions (viewing, downloading, metadata, comments)
  - Assign users to roles via `[[permissions.user_roles]]` sections
  - Hierarchical access control (parent folder restrictions apply to children)
  - Access control applies to gallery views, previews, image viewing, and API endpoints

- **Enhanced Login System**: Improved user experience and security
  - Consolidated JavaScript utilities in `/static/login.js` with cache busting
  - Interstitial passkey enrollment page after email login
  - Return URL functionality to redirect users after successful login
  - Rate limiting protection against brute force attacks
  - Fixed timing issue with asset_url filter not encoding versions

- **Improved Asset Management**: Better cache busting and static file handling
  - Custom Liquid filter `asset_url` for automatic cache busting
  - Thread-safe file version caching with modification time tracking
  - Support for CSS and JS file versioning across cascading directories
  - Fixed race condition where template engine loaded before static file versions

### Changed
- **TOML Library Migration**: Switched from `toml` crate to `toml_edit` throughout codebase
  - Better serialization support with structure preservation
  - Improved error handling for configuration parsing
  - Maintains formatting and comments when saving user database

- **User Database Format**: Simplified TOML serialization using serde directly
  - Removed complex JSON-to-TOML conversion code (300+ lines reduced to ~10 lines)
  - Users stored as proper TOML tables: `[users.username]`
  - Passkeys stored as array of tables: `[[users.username.passkeys]]`
  - All fields properly serialized as TOML values (not JSON strings)
  - Clean, human-readable format with proper indentation

- **CSS Architecture Improvements**: Consolidated color definitions and theming
  - Moved hardcoded colors from `login.css` to CSS variables in `style.css`
  - Added comprehensive message color variables for consistent theming
  - Centralized all theme colors in root CSS variables for easier customization
  - Improved contrast on login pages for better accessibility
  - Added button disabled states and danger button colors

- **Template Organization**: Restructured login templates for better maintainability
  - Moved login-related templates to `templates/modules/` directory
  - Separated inline styles and JavaScript to external files
  - Fixed LoginUtils availability issues with proper DOMContentLoaded handling

- **Database Operations**: Enhanced thread safety and async support
  - Implemented `Arc<RwLock<T>>` for thread-safe user database operations
  - Improved error handling and logging for database operations
  - Better concurrent access patterns for user management

- **Build System**: Improved cross-platform build support
  - Windows builds now use vcpkg for OpenSSL installation instead of chocolatey
  - Re-enabled Windows and macOS builds in CI/CD workflows
  - Added `OPENSSL_STATIC=1` for better Rust compilation support
  - Improved build reliability across all platforms

### Technical Improvements
- **Testing Coverage**: Added comprehensive integration tests
  - Cascading static directories functionality tests
  - Asset URL filter unit and integration tests
  - Null email provider integration tests
  - Template rendering with cache busting tests

- **Error Handling**: Improved error messages and logging
  - Better error reporting for configuration issues
  - Enhanced debugging information for static file operations
  - Clearer error messages for authentication failures

- **Performance Optimizations**: Various performance improvements
  - Optimized file version caching with background refresh
  - Improved directory scanning for static files
  - Better memory usage patterns for large file collections

### Dependencies
- Added `liquid-core` for custom Liquid filter implementation
- Migrated from `toml` to `toml_edit` with serde support features
- All existing dependencies updated to latest compatible versions

### Backward Compatibility
- All changes maintain backward compatibility with existing configurations
- Single static directory configuration still supported: `directories = "static"`
- Existing email configuration continues to work unchanged
- Template structure and API endpoints remain the same

## Previous Versions

### [0.1.0] - Initial Release
- Basic photo gallery functionality
- Multiple gallery support
- Image processing with WebP support
- Markdown-based posts system
- Email-based authentication
- Responsive web interface
- ICC color profile preservation
- Copyright watermarking