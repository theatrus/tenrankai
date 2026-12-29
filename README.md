# Tenrankai

[![CI](https://github.com/theatrus/tenrankai/actions/workflows/ci.yml/badge.svg)](https://github.com/theatrus/tenrankai/actions/workflows/ci.yml)
[![Security Audit](https://github.com/theatrus/tenrankai/actions/workflows/security.yml/badge.svg)](https://github.com/theatrus/tenrankai/actions/workflows/security.yml)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.94%2B-orange.svg)](https://www.rust-lang.org)
[![Dependencies](https://deps.rs/repo/github/theatrus/tenrankai/status.svg)](https://deps.rs/repo/github/theatrus/tenrankai)
[![GitHub release](https://img.shields.io/github/release/theatrus/tenrankai.svg)](https://github.com/theatrus/tenrankai/releases)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](https://github.com/theatrus/tenrankai/pulls)

A high-performance web-based photo gallery server written in Rust using the Axum web framework. Tenrankai provides a responsive gallery interface with automatic image resizing, metadata extraction, and intelligent caching.

It's a gallery, CMS, and blog platform relying on nothing more than folders and files. Simply drop files in, or even use SyncThing to keep your gallery or website up to date.

The name "Tenrankai" (展覧会) is Japanese for "exhibition" or "gallery show", reflecting the project's purpose as a platform for displaying photographic collections.

## Features

- **Responsive Web Gallery**: Mobile-friendly masonry layout that adapts to different screen sizes
- **Automatic Image Processing**: On-the-fly image resizing with caching for multiple sizes
- **High-DPI Support**: Automatic @2x image generation for retina displays
- **Metadata Extraction**: EXIF data parsing including camera info, GPS coordinates, and capture dates
- **Smart Caching**: Persistent metadata caching and image cache with background refresh
- **Multiple Format Support**: Automatic WebP delivery for supported browsers with JPEG fallback, PNG support with transparency preservation
- **TIFF Images**: TIFF files with 8, 16 or 32 bits per channel, shown as WebP or JPEG. Next to an image with the same name, a TIFF file is one of its versions
- **Animated Images**: Animated GIF and WebP images play on their own page, as resized WebP, and albums show how long they take
- **Optional AVIF Support**: Full HDR AVIF encoding/decoding with gain map preservation for HDR tone mapping (when built with AVIF feature)
- **Color Profile Preservation**: Full ICC profile support for JPEG, PNG, WebP, and AVIF, including Display P3
- **Hiding Faces**: Cover the faces in all images of a gallery, found on your own server with a model that comes with it ([YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet), MIT license)
- **Copyright Watermarking**: Intelligent watermark placement with automatic text color selection
- **Markdown Support**: Folder descriptions and image captions via markdown files
- **Hidden Folders**: Hide folders from listings while keeping them accessible via direct URL
- **New Image Highlighting**: Configurable highlighting of recently modified images
- **Multiple Blog Systems**: Support for multiple independent blog/posts systems with markdown
- **Dark Theme Code Blocks**: Optimized code block styling for readability in dark theme
- **Email-based Authentication**: Secure passwordless login system with email verification links
- **User Authentication**: Optional user authentication system with rate limiting
- **Email Provider Support**: Pluggable email provider system with Amazon SES and null providers
- **Cascading Static Files**: Support for multiple static directories with file overlay precedence
- **WebAuthn/Passkey Support**: Modern passwordless authentication with biometric login
- **Pluggable User Storage**: Store users in TOML files, SQLite, PostgreSQL, or DynamoDB
- **S3 Storage Support**: Store galleries, caches, templates, posts, and static files on Amazon S3
- **Astrophotography Support**: Plate solving via [seiza](https://crates.io/crates/seiza) with object overlays, sky maps on image detail pages, and live transient (supernova) markers
- **AI Image Analysis**: Optional keywords from a model that runs in the server, or keywords and alt-text from OpenAI
- **RSS Feeds**: Per-blog and per-category feeds with rich Open Graph metadata
- **Post Categories**: Path-style category URLs configured via `_categories.md`
- **Web-Based Post Editor**: In-browser post creation and editing with a gallery image picker (permission-gated)
- **Flexible Image URLs**: Choose filename, sequence, or stable unique-ID image indexing per gallery
- **React/TypeScript Frontend**: Vite-built frontend assets served from disk — frontend changes need no Rust recompile

## Installation

### Prerequisites

- Rust 1.101 or later (automatically managed by rust-toolchain.toml)
- Node.js 24.15+ and npm (for building the React/TypeScript frontend assets; Node.js 22.22.2+ is also supported)
- DejaVuSans.ttf font file (required for watermarking)

### Building from Source

```bash
git clone https://github.com/theatrus/tenrankai.git
cd tenrankai

# Full build: frontend assets + release binary
make release

# Or step by step:
npm install && npm run build      # Build frontend assets into static/
cargo build --release             # Build the server (with AVIF support)

# Build without AVIF for easier compilation (especially on Windows)
cargo build --release --no-default-features
```

Frontend assets are served from disk, not embedded in the binary — changing
frontend code only requires `npm run build` (or `make frontend`), not a Rust
recompile.

The project includes a `rust-toolchain.toml` file that will automatically download and use the pinned Rust toolchain when you run cargo commands. This ensures consistent builds across all development environments.

### Docker

Tenrankai includes production-ready Docker support with optimized multi-stage builds.

#### Quick Start

```bash
# Pull from GitHub Container Registry (when available)
docker pull ghcr.io/theatrus/tenrankai:latest

# Or build locally
docker build -t tenrankai:latest .

# Run the container (expects config.toml inside the mounted config directory)
docker run -d \
  --name tenrankai \
  -p 8080:8080 \
  -v ./config:/app/config:ro \
  -v ./photos:/app/photos:ro \
  -v ./cache:/app/cache \
  tenrankai:latest

# Or use docker-compose (recommended for complex setups)
# See docker-compose.example.yml for a complete example with all options
docker-compose up -d
```

#### Docker Image

The Docker image (~168 MB) includes full AVIF support with HDR and gain maps, using an optimized release build with a ~45 MB binary. The container runs as a non-root user for security.

#### Volume Mounts

The container expects these volumes:
- `/app/config` - Configuration directory containing `config.toml` (and optionally `users.toml`), read-only recommended
- `/app/photos` - Photo directories (read-only recommended)
- `/app/cache` - Image cache directory (read-write)
- `/app/static` - Optional: Custom static assets
- `/app/templates` - Optional: Custom templates (see below for override examples)

#### Environment Variables

```bash
# Set custom log level
docker run -e RUST_LOG=debug ...
```

To override the host, port, or config path, replace the default command:

```bash
docker run ... tenrankai:latest --config /app/config/config.toml serve --host 0.0.0.0 --port 3000
```

#### Security Considerations

- Container runs as non-root user (UID 1001)
- Mount config and photos as read-only (`:ro`)
- Never include secrets in the image
- Use environment variables or mounted files for sensitive data

#### Template Overrides

Tenrankai supports multiple template directories with a precedence system, allowing you to override specific templates while using the built-in defaults.

**Basic Override Example:**
```bash
# Create custom templates directory
mkdir -p custom-templates/partials

# Create a custom header
cat > custom-templates/partials/_header.html.liquid << 'EOF'
<!DOCTYPE html>
<html>
<head>
    <title>My Custom Gallery</title>
    <style>
        header { background-color: #2c3e50; color: white; }
    </style>
</head>
<body>
    <header>
        <h1>My Photography Portfolio</h1>
    </header>
    <main>
EOF

# Update the config to use both directories
mkdir -p config
cat > config/config.toml << 'EOF'
[templates]
# Custom templates override built-in ones
directories = ["custom-templates", "templates"]
EOF

# Run with Docker
docker run -d \
  -p 8080:8080 \
  -v ./config:/app/config:ro \
  -v ./custom-templates:/app/custom-templates:ro \
  -v ./photos:/app/photos:ro \
  -v ./cache:/app/cache \
  tenrankai:latest
```

**Advanced Theme Example:**
```bash
# Create a complete theme override
mkdir -p themes/dark/{partials,pages,modules}

# Run with theme (config directory contains config.toml)
docker run -d \
  -p 8080:8080 \
  -v ./config:/app/config:ro \
  -v ./themes:/app/themes:ro \
  -v ./photos:/app/photos:ro \
  -v ./cache:/app/cache \
  tenrankai:latest
```

Where `config/config.toml` contains:
```toml
[templates]
directories = ["themes/dark", "templates"]
```

**How It Works:**
- Templates are searched in order - first match wins
- You only need to override the specific templates you want to customize
- Missing templates fall back to the next directory
- Partials follow the same rules, allowing mix-and-match

**Common Override Patterns:**
- **Brand customization**: Override `_header.html.liquid` and `_footer.html.liquid`
- **Layout changes**: Override `modules/gallery.html.liquid`
- **Style updates**: Override partials while keeping page structure
- **A/B testing**: Switch between template sets via config

### Build Options

**AVIF Feature Flag**: Tenrankai includes optional AVIF support that can be disabled for easier builds on platforms where AVIF dependencies are difficult to compile.

- **With AVIF (Default)**: Full HDR AVIF support including gain maps, ICC profiles, and advanced color management
- **Without AVIF**: AVIF files are ignored, resulting in smaller binaries and simpler dependency requirements

**Platform Recommendations**:
- **Linux/macOS**: Use default build with AVIF support
- **Windows**: Consider using `--no-default-features` if you encounter build issues with AVIF dependencies

## Configuration

Tenrankai uses a two-tier configuration system:

1. **Bootstrap config** (`config.toml`): Server settings, email, OpenAI - static settings
2. **ConfigStorage** (`config.d/`): Site-specific configuration that can be managed via CLI or admin API

### Quick Setup

```bash
# Initialize ConfigStorage directory with a default site
cargo run -- config init config.d

# Add galleries and posts to your site
cargo run -- config add-gallery photos --site default --source photos --url-prefix /gallery
cargo run -- config add-posts blog --site default --source posts/blog --url-prefix /blog
```

### Bootstrap Configuration (config.toml)

```toml
[server]
host = "127.0.0.1"
port = 3000
# memory_budget_fraction = 0.5  # Part of the free memory for processing images

[app]
name = "My Gallery"
config_storage = "config.d"  # Path to ConfigStorage directory

# Email configuration (required for login emails)
[email]
from_address = "noreply@yourdomain.com"
from_name = "My Gallery"
provider = "ses"  # Options: "ses" or "smtp" for production, "null" for development
region = "us-east-1"
```

### ConfigStorage Directory Structure

```
config.d/
  sites/
    default/
      site.toml              # Site settings (hostnames, templates, static dirs)
      galleries/
        main.toml            # Gallery configuration
        portfolio.toml
      posts/
        blog.toml            # Posts/blog configuration
      permissions.toml       # Roles and user permissions
```

### Site Configuration (site.toml)

```toml
hostnames = ["localhost", "example.com"]
templates = ["templates"]
static_files = ["static"]
base_url = "https://example.com"
cookie_secret = "change-me-in-production"
user_database = "users.toml"
storage_prefix = "/data/sites/default"  # Base path for galleries/posts
```

### Gallery Configuration

```toml
# config.d/sites/default/galleries/main.toml
name = "main"
url_prefix = "/gallery"
source_directory = "photos"       # Relative to storage_prefix
cache_directory = "cache/main"
jpeg_quality = 85
webp_quality = 85.0
copyright_holder = "Your Name"
image_indexing = "filename"  # or "sequence", "unique_id"
new_threshold_days = 7

[thumbnail]
width = 300
height = 300

[medium]
width = 1200
height = 1200
```

**Image Indexing Modes** (how images are addressed in URLs):
- `filename` (default): `/gallery/image/IMG_1234.jpg` — predictable, exposes filenames
- `sequence`: `/gallery/image/1` — clean URLs, but unstable when images change
- `unique_id`: `/gallery/image/a8k3m9` — stable and privacy-friendly

### Posts Configuration

```toml
# config.d/sites/default/posts/blog.toml
name = "blog"
source_directory = "posts/blog"   # Relative to storage_prefix
url_prefix = "/blog"
posts_per_page = 20
refresh_interval_minutes = 30
```

### CLI Config Commands

```bash
cargo run -- config init <path>                    # Initialize ConfigStorage
cargo run -- config list-sites                     # List all sites
cargo run -- config add-site <name> --hostname <host>
cargo run -- config list-galleries <site>          # List galleries
cargo run -- config add-gallery <name> --site <site> --source <dir> --url-prefix <prefix>
cargo run -- config list-posts <site>              # List posts configs
cargo run -- config add-posts <name> --site <site> --source <dir> --url-prefix <prefix>
```

### Key Configuration Options

**Site Configuration (site.toml):**
- `hostnames`: List of hostnames this site responds to
- `templates`: Template directory paths (first match wins)
- `static_files`: Static file directory paths
- `base_url`: Public URL for the site (required for WebAuthn)
- `cookie_secret`: Secret for signing session cookies
- `user_database`: Path to user database file
- `storage_prefix`: Base path for galleries/posts (security boundary)

**Gallery Configuration:**
- `name`: Unique identifier for the gallery
- `url_prefix`: URL path (e.g., `/gallery`, `/portfolio`)
- `source_directory`: Photo directory (relative to storage_prefix)
- `cache_directory`: Cache directory (relative to storage_prefix)
- `new_threshold_days`: Days to consider an image "new"
- `jpeg_quality`: JPEG compression quality (1-100)
- `webp_quality`: WebP compression quality (0.0-100.0)
- `copyright_holder`: Name for watermarking (optional)
- `search`: Let people search the gallery (default: false)
- `gallery_template`: Custom template (default: "modules/gallery.html.liquid")
- `image_detail_template`: Custom template (default: "modules/image_detail.html.liquid")

**Email Configuration (config.toml):**
- `from_address`: Email address to send from (required)
- `from_name`: Display name for the sender (optional)
- `provider`: Email provider ("ses" or "null")
- **Amazon SES**: `region`, optional `access_key_id`, `secret_access_key`
- **Null Provider**: Logs emails to console for development

### S3 Storage Configuration

Tenrankai supports Amazon S3 for storing galleries, caches, templates, posts, and static files. Use URL-based configuration with the `s3://` scheme:

```toml
# Gallery with S3 source and cache
[[galleries]]
name = "main"
source_directory = "s3://mybucket/photos?region=us-west-2"
cache_directory = "s3://mybucket/cache/main?region=us-west-2"

# Static files from S3 with signed URL redirects
[static_files]
directories = ["s3://mybucket/static?region=us-west-2"]
use_redirects = true  # Redirect to presigned URLs for direct S3 download

# Templates from S3 with local override
[templates]
directories = ["templates-local", "s3://mybucket/templates?region=us-west-2"]

# Posts from S3
[[posts]]
name = "blog"
source_directory = "s3://mybucket/posts?region=us-west-2"
```

**S3 URL Format:**
- Basic: `s3://bucket/prefix`
- With region: `s3://bucket/prefix?region=us-west-2`
- With custom endpoint (MinIO): `s3://bucket/prefix?endpoint=http://localhost:9000`

**AWS Credentials:**
The S3 backend uses the AWS SDK default credential chain:
1. Environment variables (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`)
2. AWS credentials file (`~/.aws/credentials`)
3. IAM role credentials (for EC2, ECS, Lambda)

**Hybrid Configurations:**
Mix local and S3 storage for optimal performance:
```toml
# Local source for fast processing, S3 cache for CDN distribution
[[galleries]]
source_directory = "photos"  # Local filesystem
cache_directory = "s3://mybucket/cache?region=us-west-2"  # S3 for cached images
```

## Usage

### Running the Server

```bash
# Using default config.toml with AVIF support
cargo run --release -- serve

# Run without AVIF support (faster builds, especially on Windows)
cargo run --release --no-default-features -- serve

# With custom configuration
cargo run --release -- --config /path/to/config.toml serve

# Specify host and port
cargo run --release -- serve --host 0.0.0.0 --port 8080

# Enable debug logging
cargo run --release -- --log-level debug serve
```

### Command Line Options

Global options (before the subcommand):
- `--config <path>`: Path to configuration file (default: config.toml)
- `--log-level <level>`: Set logging level (trace, debug, info, warn, error)

Serve command options:
- `--host <address>`: Override configured host address
- `--port <number>`: Override configured port
- `--quit-after <seconds>`: Auto-shutdown after specified seconds (useful for testing)

### Utility Commands

#### AVIF Debug Command

Analyze AVIF files to inspect their HDR properties, color spaces, and gain maps:

**Note**: This command is only available when building with AVIF support (default build).

```bash
# Basic analysis
cargo run -- avif-debug path/to/image.avif

# Detailed technical information
cargo run -- avif-debug path/to/image.avif --verbose
```

This command displays:
- Image dimensions and file size
- Color space properties (primaries, transfer characteristics, matrix coefficients)
- HDR detection results
- Gain map presence and parameters
- CLLI (Content Light Level Information) data
- ICC profile information
- Detailed HDR detection logic (with --verbose)

#### Cache Management

Inspect and maintain a gallery's image cache:

```bash
cargo run -- cache report -g main                 # Report format coverage
cargo run -- cache cleanup -g main                # Clean up outdated entries
cargo run -- cache list-composites -g main        # List composite preview images

# Invalidate cache entries to force regeneration (recursive by default)
cargo run -- cache invalidate -g main                              # Entire gallery
cargo run -- cache invalidate -g main -p "vacation"                # Folder and subfolders
cargo run -- cache invalidate -g main -t image -p "folder/img.jpg" # Single image
cargo run -- cache invalidate -g main --size gallery --size medium # Specific sizes only
```

#### AI Image Analysis

Tenrankai can find keywords for gallery images, for search and tag pages. Only
people with `can_see_ai_analysis` see them.

With an `[image_tagger]` section in `config.toml`, a model that runs in the
server does this, and no image leaves it:

```toml
[image_tagger]
```

This is all it needs. When the server starts for the first time, it downloads
the model (0.9 GB) into `cache/image-tagger`. It then tags all images in the
background, up to 500 every 15 minutes. New images go first: it tags them a few
seconds after an upload, or when the gallery's next rescan finds them. An image
takes one or two seconds. While it works, the server needs about 1.5 GB more
memory.
`config.example.toml` has the other settings.

The model is [RAM++](https://github.com/xinyu1205/recognize-anything) (Apache
License 2.0), as converted for [photo-tagger](https://github.com/logic/photo-tagger).
It knows 4,585 English tags, and doesn't recognize people or write alt-text.
Some of its keywords are wrong; `ignore_tags` leaves out the ones that bother
you. Without internet access, put `ram.onnx` and `labels.tsv` from photo-tagger's
[release](https://github.com/logic/photo-tagger/releases/tag/model-1) into the
directory yourself.

With an `[openai]` section instead, the OpenAI Vision API gives keywords and
alt-text.

```bash
cargo run -- analyze-images -g main       # Analyze images and store results
cargo run -- clear-analysis -g main       # Clear stored AI analysis data
```

Images that have keywords already keep them. `analyze-images --force` replaces
them, but keeps the alt-text if the model gives none.

##### Tag Images on Another Machine

If the server with your gallery doesn't have the memory, the tagger can run as
its own program, there or on another machine. It needs no gallery, users or
storage, and keeps nothing. Its `config.toml` needs only this:

```toml
[image_tagger]
api_key = "a long random text"
```

```bash
tenrankai tag-server --listen 0.0.0.0:8080
```

The gallery's `config.toml` has this section, and no `[image_tagger]`:

```toml
[image_analysis]
api_url = "http://tagger.example.net:8080/v1/responses"
api_key = "a long random text"
```

This analyzes all images, and new ones first, as `[image_tagger]` does. To leave
that out, set `enable_background_analysis` or `analyze_new_images` to `false`.
Any other server that speaks OpenAI's Responses API works too, with its `model`.
If it costs money, note that new images have no limit.

The tag server speaks plain HTTP. Put it behind a VPN or an HTTPS proxy if the
images cross a network you don't trust. `GET /healthz` answers without the key.

#### Site Administrators

```bash
cargo run -- admin add <username>     # Grant site admin access
cargo run -- admin remove <username>
cargo run -- admin list
```

## Gallery Features

### Videos

Galleries can mix photos and short videos, with poster thumbnails, duration badges,
photo/video filters, and an inline player with seeking and fullscreen controls.
MP4, MOV, M4V, WebM, and MKV originals are preserved. A background worker prepares
web playback and shows progress or failure without blocking uploads or browsing.
The implementation and rollout plan is in [Video support](docs/design/video-support.md).

Enable **Enable video clips** in the gallery's admin settings, or add the following to
its gallery TOML after upgrading the server:

```toml
allow_video_embedding = true # Set false for poster-only link previews with a click-to-play prompt.

[video]
reencode = "auto" # auto, never, always
max_duration_seconds = 300
max_source_bytes = 536870912
max_output_bytes = 268435456
```

Galleries without `[video]` retain their existing image behavior. Playback and
posters follow folder visibility; original downloads require the original-download
permission. Technical details, exact dates, and GPS follow the existing metadata
permissions. Captions and picks use extension-qualified video sidecars such as
`clip.mov.md` and `clip.mov.toml`, keeping same-stem photos independent.

A Live Photo from an iPhone shows as one photo, with a button on its page that
plays the clip. For this, the photo and the clip have to be in the same folder
with the same name (`IMG_1234.HEIC` and `IMG_1234.MOV`), and the clip needs the
identifier that the iPhone writes in it. The clip is hidden, moved, copied,
renamed and deleted together with its photo. The zip file of a folder has only
the photo. Without `[video]`, clips don't show and stay where they are.

Video detail links include Open Graph metadata for the prepared MP4 by default,
with the poster retained for clients that show image previews. Disable **Allow
video embeds in link previews** in the gallery's admin settings, or set
`allow_video_embedding = false` at the top level of its gallery TOML, to show a
poster and a "Click to play" prompt linking to the detail page. This setting does
not require preparing the clip again. Link previews use the gallery's existing
view permissions; private and hidden clips are not exposed to anonymous crawlers.

Install FFmpeg **5.1 or later** with `libx264`, AAC, `zscale`, `tonemap`, and the
`filter_units` bitstream filter. Ubuntu 24.04's `ffmpeg` package provides these.
Video tools are optional for existing image-only galleries; Docker includes them.

```sh
tenrankai video doctor --smoke-test
tenrankai video probe /path/to/clip.mov
tenrankai video prepare /path/to/clip.mov --output /path/to/new-preview-directory
```

The default playback target is a faststart H.264/AAC MP4, fitting within 1920 by
1080 (or 1080 by 1920 for portrait clips). Compatible streams are copied without
lossy encoding. HDR with a supported PQ/HLG base layer is tone-mapped to SDR.
`--reencode never` allows lossless repackaging only; `--reencode always` prepares
all selected streams. `--poster-time SECONDS` overrides the automatic poster.

Set `TENRANKAI_FFMPEG`, `TENRANKAI_FFPROBE`, and `TENRANKAI_VIDEO_TEMP_DIR` to
override executable paths and the existing writable scratch directory. Each
command also accepts `--ffmpeg`, `--ffprobe`, and `--temp-directory`.

Preparation defaults to one job with two threads, a five-minute duration cap,
512 MiB source and 256 MiB output budgets, and a 1 GiB free-space reserve. The
output directory contains `playback.mp4`, `poster.jpg`, and `manifest.json`.
The manifest includes private source metadata and is intended for operator
inspection, not public serving.

### Search

With `search = true` in a gallery's configuration, its pages have a search box. A search like `/gallery/_search?q=red+boat` shows all images that have every one of these words in a tag, an AI keyword, the caption, the title of a folder they are in, or the file name. A word also finds longer words that start with it, so "boat" finds "boats".

`type:` leaves out everything of another type, alone or beside other words: `type:gif boat`. It takes `image`, `video`, `raw`, `animated` (GIF and WebP images that move), or a file extension such as `jpg` or `dng`. With several types, an image must have all of them, so `type:gif type:animated` leaves out GIFs that don't move. The type comes from the file extension, except for `animated`, which comes from the image itself. `raw` also finds images that have a RAW file, for those who may download it.

People only find what they may see: tags count for those who may see tags, AI keywords for those with `can_see_ai_analysis`, and hidden images for those with `can_see_hidden`. File names only count with `image_indexing = "filename"`. A search shows at most 500 images, and says so when there are more.

The box in a folder searches that folder and the ones below it (`&in=2024/iceland`). The results say how many matches there are, with links to the folders that have them and to the whole gallery.

### Multiple Galleries

Tenrankai supports multiple independent gallery instances, each with its own:
- Source directory for photos
- URL prefix for web access
- Cache directory and settings
- Templates (customizable per gallery)
- Image quality and pagination settings

Example URLs for different galleries:
- Main gallery: `http://localhost:8080/gallery/`
- Portfolio: `http://localhost:8080/portfolio/`
- Archive: `http://localhost:8080/photos/archive/`

### Gallery Organization

#### Directory Structure

```
photos/
├── vacation-2024/
│   ├── _folder.md          # Folder description (markdown)
│   ├── IMG_001.jpg
│   ├── IMG_001.md          # Image caption (markdown)
│   └── IMG_002.jpg
└── landscapes/
    ├── _folder.md
    └── sunset.jpg
```

### Markdown Support

- `_folder.md`: Place in any directory to add a description that appears at the top of the gallery page
- `<imagename>.md`: Create alongside any image to add a caption (e.g., `sunset.jpg` → `sunset.md`)

#### Advanced Folder Configuration

Folders can use TOML front matter in `_folder.md` files for advanced configuration:

```markdown
+++
hidden = true
title = "Private Collection"

# Optional: Configure folder-specific permissions
[permissions]
# Remove public access for this folder
public_role = "none"

# Define a custom role for this folder
[permissions.roles.family]
name = "family"
permissions = { can_view = true, can_download_original = true, can_add_comments = true }

# Assign users to the family role
[[permissions.user_roles]]
username = "alice"
roles = ["family"]

[[permissions.user_roles]]
username = "bob"
roles = ["family"]
+++

# Optional Markdown Content

This folder is hidden from gallery listings but remains accessible via direct URL.
```

**Configuration Options:**
- `hidden = true`: Hides the folder from gallery listings, previews, and counts (but allows direct access)
- `title = "Custom Name"`: Override the folder display name
- `permissions`: Configure folder-specific access control with flexible roles

**Hidden Folders:**
- Do not appear in gallery navigation or listings
- Are excluded from gallery preview images and image counts
- Remain fully accessible if you know the direct URL
- Perfect for private collections or work-in-progress galleries

**Access Control:**
- Uses flexible role-based permissions (see Permission System below)
- Folder permissions override gallery-level permissions
- Access restrictions are hierarchical (parent folder restrictions apply to children, unless a child has its own `public_role`, `default_authenticated_role`, or role for the user)
- Fine-grained control over viewing, downloading, metadata, and more

## Permission System

Tenrankai uses a flexible role-based access control (RBAC) system that allows fine-grained control over who can view, download, and interact with your galleries.

### Key Features

- **Flexible Roles**: Define custom roles with specific permissions
- **Role Inheritance**: Roles can inherit permissions from other roles
- **Multi-Level Control**: Set permissions at both gallery and folder levels
- **Fine-Grained Permissions**: Control viewing, downloading, metadata, comments, and more
- **User-Friendly Configuration**: Simple TOML-based configuration

### Available Permissions

- **Viewing**: `can_view` - Basic viewing access
- **Information Display**:
  - `can_see_technical_details` - Camera settings, EXIF data
  - `can_see_exact_dates` - Exact capture dates (vs approximate)
  - `can_see_location` - GPS coordinates and map links
- **Downloading**:
  - `can_download_medium` - Medium-sized images
  - `can_download_large` - Large images
  - `can_download_original` - Original full-resolution files
- **Metadata & Interaction**:
  - `can_read_metadata` - View comments, tags, picks
  - `can_add_comments` - Add new comments
  - `can_edit_own_comments` - Edit their own comments
  - `can_delete_own_comments` - Delete their own comments
  - `can_set_picks` - Set pick/reject status
  - `can_add_tags` - Add tags to images
  - `can_see_tags` - See tags, and the page with all images that have a tag, without `can_read_metadata`. Use it to show tags to visitors.
  - `can_see_ai_analysis` - See the AI description and keywords, and images with a keyword on its tag page
- **Moderation**:
  - `can_edit_any_comments` - Edit anyone's comments
  - `can_delete_any_comments` - Delete anyone's comments
- **Full Control**: `owner_access` - Bypass all restrictions

### Site-Level Permissions

Configure permissions in ConfigStorage:

```toml
# config.d/sites/default/permissions.toml

# Role for unauthenticated users (omit for no public access)
public_role = "viewer"

# Default role for authenticated users without specific assignments
default_authenticated_role = "contributor"

# Define custom roles
[roles.viewer]
permissions = { can_view = true, can_download_medium = true }

[roles.contributor]
inherits = "viewer"  # Inherit all viewer permissions
permissions = {
    can_see_technical_details = true,
    can_see_exact_dates = true,
    can_see_location = true,
    can_download_large = true,
    can_read_metadata = true,
    can_add_comments = true,
    can_edit_own_comments = true,
    can_set_picks = true
}

[roles.admin]
permissions = { owner_access = true }  # Full access

# Assign roles to users (array of tables: { username, roles = [...] })
[[user_roles]]
username = "alice"
roles = ["admin"]

[[user_roles]]
username = "bob"
roles = ["contributor"]
```

Permissions can also be managed via the admin API at `/_admin/api/sites/{site}/permissions`.

### Folder-Level Permissions

Override gallery permissions for specific folders in `_folder.md`:

```markdown
+++
title = "Private Collection"

[permissions]
# Remove public access for this folder
public_role = "none"

# Custom role for this folder
[permissions.roles.family]
name = "family"
permissions = { 
    can_view = true,
    can_download_original = true,
    can_add_comments = true
}

# Assign users
[[permissions.user_roles]]
username = "mom"
roles = ["family"]
+++
```

### Common Patterns

**Public Portfolio** - View only, no downloads:
```toml
public_role = "viewer"
[galleries.permissions.roles.viewer]
permissions = { can_view = true }
```

**Client Access** - View and download, no comments:
```toml
public_role = "none"  # No public access
[[galleries.permissions.user_roles]]
username = "client1"
roles = ["client"]

[galleries.permissions.roles.client]
permissions = { 
    can_view = true,
    can_download_medium = true,
    can_see_technical_details = true
}
```

**Team Collaboration** - Full interaction for team:
```toml
default_authenticated_role = "team_member"

[galleries.permissions.roles.team_member]
permissions = {
    can_view = true,
    can_download_original = true,
    can_read_metadata = true,
    can_add_comments = true,
    can_set_picks = true,
    can_add_tags = true
}
```

### Permission Resolution

1. **User-specific roles** are checked first (both folder and gallery level)
2. **Default authenticated role** applies if no specific roles found
3. **Public role** applies to unauthenticated users
4. **Folder permissions** override gallery permissions
5. **Multiple roles** are merged with OR logic (most permissive wins)
6. **Owner access** bypasses all restrictions

## Posts System

Tenrankai includes a flexible posts/blog system that supports multiple independent collections:

### Post Format

Posts are markdown files with TOML front matter:

```markdown
+++
title = "My Post Title"
summary = "A brief summary of the post"
date = "2024-08-24"
+++

# Post Content

Your markdown content here...
```

### Multiple Post Systems

Configure multiple post systems in ConfigStorage:

```toml
# config.d/sites/default/posts/blog.toml
name = "blog"
source_directory = "posts/blog"    # Relative to storage_prefix
url_prefix = "/blog"
posts_per_page = 20
refresh_interval_minutes = 30

# config.d/sites/default/posts/stories.toml
name = "stories"
source_directory = "posts/stories"
url_prefix = "/stories"
posts_per_page = 10
```

Or use the CLI:
```bash
cargo run -- config add-posts blog --site default --source posts/blog --url-prefix /blog
cargo run -- config add-posts stories --site default --source posts/stories --url-prefix /stories
```

Each system has its own:
- Source directory for markdown files
- URL prefix for web access
- Templates (customizable)
- Posts per page setting
- Optional automatic refresh interval for detecting new/changed posts

### Features

- Full CommonMark support with extensions (tables, strikethrough, footnotes)
- Automatic HTML generation from markdown
- Chronological sorting (newest first)
- Pagination support
- Subdirectory organization (URL reflects directory structure)
- Path-style category URLs with per-category RSS feeds
- Category options via `_categories.md` (archive flag, descriptions, sort weights)
- RSS feed at `/{prefix}/feed.xml` with rich Open Graph article metadata
- Hero images with gallery integration (click-through, hover details)
- Web-based post editor and creator with a gallery image picker (requires the `can_edit_content` permission)
- Embeddable posts preview block for use on other pages
- Dynamic refresh via API
- Automatic periodic refresh (configurable interval)
- Individual post reloading when files change
- Dark theme optimized code blocks with syntax highlighting
- Responsive post layout for mobile and desktop

## Astrophotography

Tenrankai has first-class support for astrophotography galleries, powered by
the [seiza](https://crates.io/crates/seiza) plate-solving library:

- **Sky Map**: Image detail pages show a sky map for images with RA/Dec metadata
- **Plate Solving**: Images with RA/Dec sidecar metadata get on-demand WCS
  solutions, persisted alongside the image metadata
- **Object Overlays**: Deep-sky objects from a catalog are overlaid on solved
  images, rendered by [`@seiza/astro-overlay`](https://www.npmjs.com/package/@seiza/astro-overlay)
  with zoomable views and touch-friendly controls. Objects are ranked
  by catalog prominence (size, brightness, whether they are named), and a
  label-density slider trades completeness for legibility on crowded fields.
  Named sources include NGC/IC/Messier, Sharpless/vdB, LBN, Cederblad, dark
  nebulae, supernova remnants, and galaxies, each independently toggleable.
- **Precise Outlines**: Objects with OpenNGC brightness contours in the v4
  object catalog draw their true shapes instead of ellipses, projected
  through the solution at serve time; a toggle in the catalog menu falls
  back to ellipses
- **Transient Markers**: Live markers (e.g. supernovae) from a separate
  transient catalog, scoped to each image's capture date; the catalog file is
  reloaded automatically when it changes, so a cron job can keep it fresh
- **Blind Solving**: Images without RA/Dec metadata are solved from the star
  field alone, using a prebuilt whole-sky pattern index

Fetch the prebuilt catalogs (`seiza download-data prebuilt --output data`, or
straight from the [v4 bundle](https://downloads.seiza.fyi/data/v4/manifest.json))
and point `config.toml` at them:

```toml
[astro]
data = "data"     # One directory with every catalog; seiza picks the files
```

`data` resolves like the seiza CLI's `--data`: the deepest star catalog in
the directory wins, and the blind index, object, transient, and minor-body
catalogs are picked up when present. Every kind also has an explicit key
that overrides the directory:

```toml
[astro]
data = "data"
star_data = "data/stars-lite-tycho2.bin"    # Star tiles (SEIZAST2)
blind_index = "data/blind-gaia16.idx"       # Blind pattern index (SEIZABI1, optional)
object_data = "data/objects.bin"            # Object catalog (v4/SEIZAOB, optional)
transient_data = "data/transients.bin"      # Transient catalog (optional)
minor_body_data = "data/minor-bodies.bin"   # Comets + asteroids (optional)
```

With neither `data` nor `star_data` set, the star catalog and blind index
are searched for in seiza's standard locations (`SEIZA_STAR_DATA`,
`SEIZA_BLIND_INDEX`, the `seiza setup` directories); the annotation
catalogs stay off unless configured.

`blind_index` is memory-mapped at first use and must come from the same
catalog as `star_data`. Without it the index is built on demand from
`star_data`, which covers only the bright tiers — small, fine-scale fields
need the prebuilt index to blind-solve.

Images are solved from their `.md` sidecar frontmatter: `ra` and `dec` give a
hinted solve, and `pixel_scale` (arcseconds per pixel) makes it a single
attempt instead of a walk up the scale ladder — worth setting, since each rung
the solver walks past is a failed solve. Images with no coordinates are blind
solved when the folder is marked `astro` or the frontmatter names a telescope.

```toml
+++
telescope = "Radian 61"
ra = "21h 18m"
dec = "+43° 57′"
pixel_scale = 2.82   # 206.265 × pixel size (µm) ÷ focal length (mm)
+++
```

When the object catalog changes, regenerate persisted overlays:

```bash
cargo run -- astro regen
```

## Image Sizes

Tenrankai automatically generates multiple sizes for each image:

- **Thumbnail**: Small preview images for gallery grid
- **Gallery**: Standard viewing size used in the gallery layout
- **Medium**: Larger size with optional copyright watermark
- **Large**: Full quality (requires authentication)

All sizes support @2x variants for high-DPI displays.

### Color Profile and HDR Support

Tenrankai preserves ICC color profiles and HDR metadata throughout the image processing pipeline:

- **JPEG**: Preserves ICC profiles and HDR gain maps in resized JPEG and AVIF images. HDR JPEGs use JPEG when the client does not advertise AVIF support.
- **PNG**: Extracts ICC profiles from iCCP chunks and preserves transparency
- **TIFF**: Keeps the ICC profile of RGB images. Images in 32-bit floating point without a profile count as linear light. CMYK images are shown without their profile, so their colors are only close. Palette images and Zstandard compression don't work
- **WebP**: Embeds ICC profiles using libwebp-sys WebPMux API
- **AVIF** (when built with AVIF feature): Full HDR support with advanced features:
  - Preserves ICC profiles and HDR metadata (color primaries, transfer characteristics, CLLI)
  - Supports gain maps for HDR/SDR tone mapping
  - Automatically detects and preserves HDR content (BT.2020, Display P3, PQ/HLG)
  - 10-bit encoding for HDR images
  - Gain map preservation during image resizing
- **Wide Gamut**: Full support for Display P3, Adobe RGB, BT.2020, and other color spaces
- **Watermarking**: Color profiles and HDR metadata maintained even when adding copyright notices

This ensures accurate color reproduction across all devices and browsers that support color management. PNG images are always served as PNG to preserve transparency and avoid quality loss.

## Authentication

Tenrankai supports both email-based and WebAuthn/Passkey authentication for secure access:

1. **User Management**: Users are managed via a TOML file (`users.toml`)
   - Copy `users.toml.example` to `users.toml`
   - Add users with their username and email address
   - No self-registration - admin manages all users
   - When `user_database` is not configured, the system runs without authentication

2. **Login Flow**:
   - User visits `/_login` and enters their username or email address
   - System sends an email with a secure login link
   - User clicks the link to authenticate
   - Session is maintained via secure HTTPOnly cookies
   - Rate limiting prevents brute force attacks (5 attempts per 5 minutes per IP)

3. **User Administration**:
   ```bash
   # List all users (default: users.toml)
   cargo run -- user list

   # Add a new user
   cargo run -- user add alice alice@example.com

   # Remove a user
   cargo run -- user remove alice

   # Update user email
   cargo run -- user update alice newemail@example.com

   # Use a different database backend
   cargo run -- user list --database sqlite://users.db
   cargo run -- user list --database "postgresql://localhost/tenrankai"
   cargo run -- user list --database "dynamodb://users-table?region=us-west-2"

   # Export users to JSON (for migration)
   cargo run -- user export --database users.toml --output users.json

   # Import users from JSON
   cargo run -- user import --database sqlite://users.db --input users.json
   ```

### WebAuthn/Passkey Authentication

Tenrankai supports modern WebAuthn/Passkey authentication for passwordless login:

**Prerequisites for WebAuthn**:
- Configure `base_url` in your `config.toml` (required for WebAuthn to work)
- HTTPS connection (required by WebAuthn specification, except for localhost)

**Features**:
- **Biometric Authentication**: Fingerprint, face recognition, or hardware security keys
- **Cross-Device Sync**: Passkeys sync across devices via platform providers (iCloud, Google, etc.)
- **Fallback Support**: Email-based login remains available when WebAuthn is unavailable
- **Multiple Passkeys**: Users can register multiple passkeys per account

**Passkey Management**:
- After email login, users are prompted to enroll a passkey for faster future logins
- Users can view their profile and manage passkeys at `/_login/profile`
- Profile page shows username, email, and registered passkeys
- Passkeys can be removed through the profile interface
- New passkeys can be enrolled from the profile page

**Login Flow with WebAuthn**:
1. User visits `/_login` and enters their username
2. If passkeys are available, user can choose passkey authentication or email fallback
3. For passkey login: Browser prompts for biometric/hardware authentication
4. For email login: Traditional email link is sent
5. After successful email login, user is offered passkey enrollment

**Email Configuration**: Configure an email provider in your `config.toml`:
- **Production**: Use `provider = "ses"` with Amazon SES for reliable email delivery, or `provider = "smtp"` with any mail server (`host`, `port`, `use_tls`, and optionally `username` and `password`)
- **Development/Testing**: Use `provider = "null"` to log emails to console instead of sending them
- **No Configuration**: Without email configuration, login URLs will be logged to the server console

### User Storage Backends

Tenrankai supports multiple storage backends for user data, enabling flexible deployment options from simple file-based storage to enterprise databases.

**Available Backends:**

| Backend | URL Format | Use Case |
|---------|------------|----------|
| TOML File | `users.toml` or `file:///path/to/users.toml` | Simple deployments, single server |
| SQLite | `sqlite:///path/to/users.db` | Local database, easy backup |
| PostgreSQL | `postgresql://user:pass@host/db` | Production, multi-server |
| DynamoDB | `dynamodb://table-name?region=us-west-2` | Serverless, AWS-native |

**Configuration:**

```toml
[app]
# TOML file (default, backward compatible)
user_database = "users.toml"

# SQLite database
user_database = "sqlite://data/users.db"

# PostgreSQL (shared across multiple servers)
user_database = "postgresql://user:pass@localhost/tenrankai"

# DynamoDB (serverless)
user_database = "dynamodb://tenrankai-users?region=us-west-2"
```

**Multi-Site Support:**

All database backends support multi-tenant isolation. Each site gets its own namespace:
- TOML: Separate file per site
- SQL: Site ID column for row-level isolation
- DynamoDB: Site ID in partition key

**Migration Between Backends:**

```bash
# Export from TOML to JSON
cargo run -- user export --database users.toml --output users.json

# Import to PostgreSQL
cargo run -- user import --database "postgresql://localhost/tenrankai" --input users.json

# Skip existing users during import
cargo run -- user import --database sqlite://users.db --input users.json --skip-existing
```

**Feature Flags:**

SQL and DynamoDB backends require feature flags:
```bash
# Build with SQL support (SQLite + PostgreSQL)
cargo build --features user-storage-sql

# Build with DynamoDB support
cargo build --features user-storage-dynamodb

# Build with all backends
cargo build --features user-storage-all
```

### Running Without Authentication

To run Tenrankai without user authentication:
1. Remove or comment out the `user_database` line in your config.toml
2. The system will allow access to all features without login
3. The user menu will not appear in the interface

This is useful for:
- Personal use on a private network
- Development and testing
- Public galleries where authentication isn't needed

## API Endpoints

### Gallery Endpoints
- `GET /gallery` - Gallery root
- `GET /gallery/{path}` - Browse specific folder
- `GET /gallery/image/{path}?size={size}` - Get resized image
- `GET /gallery/detail/{path}` - View image details page
- `GET /api/gallery/preview` - Get random gallery preview images

### Posts Endpoints (configurable prefix)
- `GET /{prefix}` - List posts with pagination
- `GET /{prefix}/{slug}` - View individual post
- `GET /{prefix}/feed.xml` - RSS feed (per-category feeds also available)
- `GET /api/posts/{name}/source` - Post markdown source (requires `can_edit_content`)
- `POST /api/posts/{name}/refresh` - Refresh posts cache

### Authentication Endpoints
- `GET /_login` - Login page
- `POST /_login/request` - Request login email (accepts username or email)
- `GET /_login/verify?token={token}` - Verify login token
- `GET /_login/logout` - Logout and clear session
- `GET /_login/profile` - User profile and passkey management page
- `GET /api/verify` - Check authentication status (JSON)

### WebAuthn/Passkey Endpoints
- `GET /_login/passkey-enrollment` - Passkey enrollment page (post-login)
- `POST /api/webauthn/check-passkeys` - Check if user has registered passkeys
- `POST /api/webauthn/register/start` - Start passkey registration
- `POST /api/webauthn/register/finish/{reg_id}` - Complete passkey registration
- `POST /api/webauthn/authenticate/start` - Start passkey authentication
- `POST /api/webauthn/authenticate/finish/{auth_id}` - Complete passkey authentication
- `GET /api/webauthn/passkeys` - List user's registered passkeys
- `DELETE /api/webauthn/passkeys/{passkey_id}` - Delete a passkey
- `PUT /api/webauthn/passkeys/{passkey_id}/name` - Rename a passkey

### Utility Endpoints
- `POST /api/refresh-static-versions` - Refresh static file version cache (authenticated)

## Performance

Tenrankai includes several performance optimizations:

- Persistent metadata caching reduces file system access
- Background cache refresh keeps data fresh without blocking requests
- Concurrent image processing with rate limiting
- Automatic cache pre-generation option for instant loading
- Browser-based caching headers for processed images

## Template Structure

Templates are organized into three directories:

```
templates/
├── pages/              # Regular page templates
│   ├── index.html.liquid
│   ├── about.html.liquid
│   ├── contact.html.liquid
│   └── 404.html.liquid
├── modules/            # Module-specific templates
│   ├── gallery.html.liquid
│   ├── image_detail.html.liquid
│   ├── posts_index.html.liquid
│   └── post_detail.html.liquid
└── partials/           # Reusable template components
    ├── _header.html.liquid
    ├── _footer.html.liquid
    └── _gallery_preview.html.liquid
```

All templates use the Liquid templating language and support includes for reusable components.

## Static Files

Tenrankai supports cascading static directories, allowing you to overlay custom files over default ones:

### Configuration

```toml
[static_files]
# Single directory (backward compatible)
directories = "static"

# OR multiple directories with precedence
directories = ["static-custom", "static-default"]
```

### File Precedence

When multiple directories are configured:
- Files in earlier directories take precedence over files in later directories
- If `logo.png` exists in both `static-custom` and `static-default`, the one from `static-custom` is served
- Files unique to any directory are accessible normally
- Useful for:
  - Custom themes that override default assets
  - Environment-specific configurations
  - Gradual migrations between asset sets

### Required Files

Place the following in one of your static directories:

- `DejaVuSans.ttf` - Required for copyright watermarking
- `favicon.svg` - Used to generate favicon.ico and PNG variants (optional)
- `robots.txt` - Custom robots file (optional, defaults provided)
- Any other static assets referenced in templates

The system will search all configured directories in order to find these files.

## Sitemap

A `sitemap.xml` is generated automatically (per site) at `/sitemap.xml`. It lists
all publicly visible resources: static pages (`pages/*.html.liquid`), publicly
viewable gallery folders and image detail pages, and posts. Folders that require
authentication — and the images inside them — are omitted, and hidden folders are
never listed.

When a site has more URLs than fit in a single sitemap file (the protocol limit is
50,000), `/sitemap.xml` becomes a sitemap index that references `/sitemap/<chunk>.xml`
files. The generated sitemap is cached per site and rebuilt at most every five minutes.
The default `robots.txt` advertises the sitemap when `base_url` is configured; the
sitemap endpoint is only served when `base_url` is set, since it requires absolute URLs.

## Logging

Control logging verbosity with the `RUST_LOG` environment variable or `--log-level` flag:

```bash
# Examples
RUST_LOG=debug cargo run
cargo run -- --log-level trace
```

## Development

Tenrankai is under active development with a comprehensive codebase and documentation.

### Development Workflow

```bash
make                   # First-time build (frontend + backend)
cargo run -- serve     # Terminal 1: server on port 3000
npm run dev            # Terminal 2: frontend hot-reload on port 5173 (proxies to 3000)
```

Visit http://localhost:5173/ during development. Before committing, run
`make check` (lint + tests for both frontend and backend).

### Documentation

- **[CONTRIBUTING.md](CONTRIBUTING.md)**: Development setup, code organization, and contribution guidelines
- **[API.md](API.md)**: Complete API reference with examples
- **[CHANGELOG.md](CHANGELOG.md)**: Detailed changelog of recent improvements
- **[README.md](README.md)**: This file - user guide and configuration reference

### Recent Major Features

- ✅ **Astrophotography Support**: Plate solving, object overlays, sky maps, and transient markers via seiza
- ✅ **RSS Feeds & Categories**: Per-blog and per-category feeds, path-style category URLs
- ✅ **Web-Based Post Editor**: In-browser post creation/editing with gallery image picker
- ✅ **AI Image Analysis**: Keywords from a model in the server, or keywords and alt-text from OpenAI
- ✅ **Cache Management CLI**: Report, cleanup, and targeted invalidation commands
- ✅ **ConfigStorage System**: Centralized site configuration via directory structure or S3
- ✅ **CLI Config Commands**: Manage sites, galleries, and posts from command line
- ✅ **Admin API**: REST API for site configuration and permissions management
- ✅ **Multi-Site Support**: Host multiple independent sites from one server
- ✅ **Pluggable User Storage**: TOML, SQLite, PostgreSQL, and DynamoDB backends for user data
- ✅ **User Migration Tools**: Export/import commands for migrating between storage backends
- ✅ **Pluggable Storage Abstraction**: S3 and filesystem backends for all components
- ✅ **S3 Storage Support**: Galleries, caches, templates, posts, and static files on S3
- ✅ **Signed URL Redirects**: Direct S3 downloads for reduced server bandwidth
- ✅ **WebAuthn/Passkey Authentication**: Biometric and hardware key login support
- ✅ **Gallery Access Control**: Folder-level authentication and user restrictions
- ✅ **User Profile Page**: Centralized passkey management interface
- ✅ **Cascading Static Directories**: Multi-directory asset management with precedence
- ✅ **Null Email Provider**: Development-friendly email logging
- ✅ **Enhanced Asset Management**: Cache busting with automatic versioning
- ✅ **Improved Authentication Flow**: Return URL support and passkey enrollment

### Planned Features

- Additional email providers (SendGrid, Mailgun, etc.)
- Full-text search across posts
- Tag-based filtering and organization

### Contributing

Contributions are welcome! Please:

1. Read [CONTRIBUTING.md](CONTRIBUTING.md) for development setup
2. Check existing issues or create new ones for bugs/features
3. Follow the established code style and testing practices
4. Submit pull requests with clear descriptions

### Architecture Highlights

- **Async Rust**: Built on Tokio with Axum web framework
- **React/TypeScript Frontend**: Vite-built assets served from disk, with hot-reload development
- **Cargo Workspace**: Core server plus reusable crates for storage, image processing, metadata, users, email, and config storage
- **Thread-Safe Operations**: Arc<RwLock<T>> for concurrent access
- **Comprehensive Testing**: Rust unit/integration tests, Vitest frontend tests, and Playwright end-to-end tests (including mobile viewports)
- **Modular Design**: Clean separation of concerns across modules
- **Configuration-Driven**: Flexible TOML-based configuration system
- **Cross-Platform CI**: Automated testing on Ubuntu, macOS, and Windows
  - **Ubuntu/macOS**: Full feature builds with AVIF support
  - **Windows**: Builds without AVIF for easier compilation

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) for details.
