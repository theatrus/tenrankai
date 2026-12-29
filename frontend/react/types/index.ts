// Common types for React components

export interface CameraInfo {
  camera_make?: string;
  camera_model?: string;
  lens_model?: string;
  iso?: number;
  aperture?: string;
  shutter_speed?: string;
  focal_length?: string;
  
  // Astronomical imaging fields
  telescope?: string;
  mount?: string;
  filters?: string;
  total_exposure_time?: number; // in hours
  ra?: string;  // Right Ascension
  dec?: string; // Declination
  
  // Additional technical details
  additional_details?: string;
}

export interface LocationInfo {
  latitude: number;
  longitude: number;
  google_maps_url: string;
  apple_maps_url: string;
}

export interface Comment {
  id: string;
  author: string;
  text: string;
  created_at: string;
  edited_at?: string;
  image_area?: ImageArea;
  /** Path of the specific version this comment was made on (for grouped images) */
  version_path?: string;
}

export interface ImageArea {
  x: number;       // Percentage (0-100)
  y: number;       // Percentage (0-100)
  width: number;   // Percentage (0-100)
  height: number;  // Percentage (0-100)
}

export type PickStatus = 'pick' | 'no_pick';

export interface ImageUserMetadata {
  // From .md sidecar file (human-editable)
  title?: string;
  description?: string; // Raw markdown
  location?: string;

  // Interactive metadata
  comments: Comment[];
  highlighted: boolean;
  pick_status?: PickStatus;
  tags: string[];
  last_modified?: string;
  modified_by?: string;

  // AI-generated metadata
  ai_keywords?: string[];
  ai_alt_text?: string;
  ai_analyzed_at?: string;
}

export interface RawFileInfo {
  path: string;
  format: string;  // e.g., "dng", "arw", "cr2"
  file_size: number;
  /** Pre-built download URL for this RAW file (/_raw/{path}) */
  download_url?: string;
}

export interface ImageVersion {
  path: string;
  version_number?: number;  // From _vN suffix, if present
  modification_date?: string;
  url_id: string;
  thumbnail_url: string;
}

export interface VideoInfo {
  state: 'pending' | 'processing' | 'ready' | 'failed';
  duration_seconds?: number;
  playback_url?: string;
  poster_url?: string;
  codec?: string;
  frame_rate?: number;
  has_audio?: boolean;
  hdr?: boolean;
}

export interface LinkedImage {
  path: string;
  /** The title of its folder */
  folder: string;
}

export interface ImageInfo {
  media_kind?: 'image' | 'video';
  video?: VideoInfo;
  /** The clip of a Live Photo */
  live_clip?: VideoInfo;
  path: string;
  name: string;
  title?: string;
  description?: string;
  dimensions: [number, number];
  capture_date?: string;
  file_size: number;
  thumbnail_url: string;
  gallery_url?: string;
  medium_url: string;
  camera_info?: CameraInfo;
  location_info?: LocationInfo;
  color_profile?: string;
  is_new: boolean;
  user_metadata?: ImageUserMetadata;
  raw_files?: RawFileInfo[];
  versions?: ImageVersion[];
  is_primary: boolean;
  /** Edited images in other folders that were made from this one */
  exports?: LinkedImage[];
  /** The image that this edited one was made from */
  original?: LinkedImage;
  /** Whether edits from Lightroom were applied, which only come close */
  approximate_edits?: boolean;
  /** Whether the pictures are those of an export, not of the file itself */
  shows_export?: boolean;
}

export interface NavigationImage {
  path: string;
  name: string;
  thumbnail_url: string;
}

export interface BreadcrumbItem {
  name: string;
  display_name: string;
  path: string;
  is_current: boolean;
}

export interface RolePermissions {
  can_view: boolean;
  can_see_hidden: boolean;
  can_see_technical_details: boolean;
  can_see_exact_dates: boolean;
  can_see_location: boolean;
  can_download_medium: boolean;
  can_download_large: boolean;
  can_download_original: boolean;
  can_download_gallery: boolean;
  can_download_raw: boolean;
  can_see_versions: boolean;
  can_read_metadata: boolean;
  can_edit_content: boolean;
  can_add_comments: boolean;
  can_edit_own_comments: boolean;
  can_delete_own_comments: boolean;
  can_set_picks: boolean;
  can_add_tags: boolean;
  can_see_tags: boolean;
  can_edit_any_comments: boolean;
  can_delete_any_comments: boolean;
  can_manage_images: boolean;
  can_use_zoom: boolean;
  can_use_tile_zoom: boolean;
  can_analyze_images: boolean;
  can_see_ai_analysis: boolean;
  can_see_ai_alt_text: boolean;
  owner_access: boolean;
}

export interface TileConfig {
  tile_size: number;       // Size of each tile in pixels
  grid_width: number;      // Number of tiles horizontally
  grid_height: number;     // Number of tiles vertically  
  tiled_width: number;     // Actual width of the tiled area (capped at 8192)
  tiled_height: number;    // Actual height of the tiled area (capped at 8192)
}

export interface ImageDetailData {
  gallery_name: string;
  image: ImageInfo;
  breadcrumbs: BreadcrumbItem[];
  prev_image?: NavigationImage;
  next_image?: NavigationImage;
  /** Extended navigation: multiple previous images (closest first) */
  prev_images: NavigationImage[];
  /** Extended navigation: multiple next images (closest first) */
  next_images: NavigationImage[];
  permissions: RolePermissions;
  tile_config?: TileConfig;
  /** Whether this image is hidden (only set for users who can see hidden images) */
  is_hidden?: boolean;
  /** Whether the gallery hides faces (only set for owners) */
  hides_faces?: boolean;
  share_url?: string;
  base_url?: string;
}

export interface GalleryItem {
  media_kind?: 'image' | 'video' | 'directory';
  video?: VideoInfo;
  path: string;
  name: string;
  title?: string;
  thumbnail_url?: string;
  gallery_url?: string;
  medium_url?: string;
  large_url?: string;
  dimensions?: [number, number];
  capture_date?: string;
  is_directory: boolean;
  is_new: boolean;
  animation_seconds?: number;
  /** Only in folders with the "Edited" view */
  edited?: boolean;
  directory_preview?: string[];
  user_metadata?: ImageUserMetadata;
}

export interface GalleryData {
  video_enabled?: boolean;
  max_video_upload_bytes?: number;
  site_name: string;
  gallery_name: string;
  gallery_path: string;
  is_root: boolean;
  breadcrumbs: BreadcrumbItem[];
  directories: GalleryItem[];
  images: GalleryItem[];
  page: number;
  total_pages: number;
  folder_title?: string;
  folder_description?: string;
  /** Raw markdown for folder description (for editing) */
  folder_description_markdown?: string;
  permissions: RolePermissions;
  /** List of hidden image filenames in this folder */
  hidden_images?: string[];
  grid_mode?: string;
  max_columns: number;
  sort_order?: SortOrder;
  sort_direction?: SortDirection;
  /** Whether to offer a view of only the edited images */
  edited_view?: boolean;
  share_url?: string;
  base_url?: string;
  /** Set on the page with all images that have this tag */
  tag?: string;
  /** Set on the page with all images that this search finds */
  search?: string;
}

export type SortOrder = 'capture_time' | 'filename' | 'custom';
export type SortDirection = 'asc' | 'desc';

export interface ApiError {
  message: string;
  status: number;
  type: 'client' | 'server' | 'network';
}
