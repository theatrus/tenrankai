export interface HideImagesResponse {
  success: boolean;
  hidden_images: string[];
}

export interface DeleteImagesResponse {
  success: boolean;
  deleted_count: number;
  errors?: string[];
}

export interface MoveImagesResponse {
  success: boolean;
  moved_count: number;
  errors: string[];
}

export interface CopyImagesResponse {
  success: boolean;
  copied_count: number;
  errors: string[];
}

export interface RenameImageResponse {
  success: boolean;
  path: string;
}

export interface FolderInfo {
  path: string;
  name: string;
  has_custom_permissions: boolean;
  image_count: number;
}

export interface CreateFolderRequest {
  name: string;
  description?: string;
}

export interface CreateFolderResponse {
  success: boolean;
  folder_path: string;
}

export interface DeleteFolderResponse {
  success: boolean;
  message: string;
}

export interface RenameFolderResponse {
  success: boolean;
  new_path: string;
}

export interface UpdateSortOrderRequest {
  sort_order: string;
  sort_direction?: string;
  custom_order_ids?: string[];
}

export interface UpdateSortOrderResponse {
  success: boolean;
  sort_order: string;
  sort_direction: string;
  custom_order: string[];
}

export class ApiError extends Error {
  constructor(public message: string, public status: number) {
    super(message);
    this.name = 'ApiError';
  }
}

async function adminRequest<T>(
  method: string,
  path: string,
  body?: unknown
): Promise<T> {
  const response = await fetch(`/_admin/api${path}`, {
    method,
    headers: { 'Content-Type': 'application/json' },
    credentials: 'same-origin',
    body: body ? JSON.stringify(body) : undefined,
  });

  if (!response.ok) {
    if (response.status === 401) {
      window.location.href = `/_login?return=${encodeURIComponent(window.location.pathname)}`;
      throw new ApiError('Unauthorized', 401);
    }
    let text = await response.text();
    try {
      text = JSON.parse(text).error || text;
    } catch { /* It isn't JSON. */ }
    throw new ApiError(text || `HTTP ${response.status}`, response.status);
  }

  return response.json();
}

/** What the server said, without the JSON around it */
export function errorText(err: unknown): string {
  const message = err instanceof Error ? err.message : 'Unknown error';
  try {
    return JSON.parse(message).error || message;
  } catch {
    return message;
  }
}

export const galleryManageApi = {
  hideImages: (galleryName: string, folderPath: string, paths: string[], hide: boolean) =>
    adminRequest<HideImagesResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath || '_root')}/images/hide`,
      { paths, hide }
    ),

  deleteImages: (galleryName: string, paths: string[]) =>
    adminRequest<DeleteImagesResponse>(
      'DELETE',
      `/galleries/${encodeURIComponent(galleryName)}/images`,
      { paths }
    ),

  moveImages: (galleryName: string, folderPath: string, paths: string[], targetFolder: string) =>
    adminRequest<MoveImagesResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath || '_root')}/images/move`,
      { paths, target_folder: targetFolder }
    ),

  copyImages: (galleryName: string, folderPath: string, paths: string[], targetFolder: string) =>
    adminRequest<CopyImagesResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath || '_root')}/images/copy`,
      { paths, target_folder: targetFolder }
    ),

  renameImage: (galleryName: string, path: string, newName: string) =>
    adminRequest<RenameImageResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/images/rename`,
      { path, new_name: newName }
    ),

  listFolders: (site: string, galleryName: string) =>
    adminRequest<{ folders: FolderInfo[] }>(
      'GET',
      `/sites/${encodeURIComponent(site)}/galleries/${encodeURIComponent(galleryName)}/folders`
    ),

  createFolder: (galleryName: string, parentFolder: string, request: CreateFolderRequest) =>
    adminRequest<CreateFolderResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(parentFolder || '_root')}/create`,
      request
    ),

  deleteFolder: (galleryName: string, folderPath: string) =>
    adminRequest<DeleteFolderResponse>(
      'DELETE',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath || '_root')}`
    ),

  renameFolder: (galleryName: string, folderPath: string, newName: string) =>
    adminRequest<RenameFolderResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath)}/rename`,
      { new_name: newName }
    ),

  /** Without `confirmed`, status 428 says what more people would get to see. */
  moveFolder: (galleryName: string, folderPath: string, targetFolder: string, confirmed = false) =>
    adminRequest<RenameFolderResponse>(
      'POST',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath)}/move`,
      { target_folder: targetFolder, confirmed }
    ),

  updateSortOrder: (galleryName: string, folderPath: string, data: UpdateSortOrderRequest) =>
    adminRequest<UpdateSortOrderResponse>(
      'PUT',
      `/galleries/${encodeURIComponent(galleryName)}/folders/${encodeURIComponent(folderPath || '_root')}/sort-order`,
      data
    ),
};
