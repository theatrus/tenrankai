export interface FaceBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ImageFaces {
  sha256: string;
  checked: boolean;
  faces: FaceBox[];
}

const encodePath = (path: string) => path.split('/').map(encodeURIComponent).join('/');

const url = (gallery: string, kind: 'faces' | 'uncovered', path: string) =>
  `/api/gallery/${encodeURIComponent(gallery)}/${kind}/${encodePath(path)}`;

async function request(address: string, init?: RequestInit): Promise<ImageFaces> {
  const response = await fetch(address, { credentials: 'same-origin', ...init });
  if (response.status === 409) {
    throw new Error('The image has changed. Load the page again to see the new one.');
  }
  if (!response.ok) {
    throw new Error(`The server answered with an error (${response.status}).`);
  }
  return response.json();
}

export const facesApi = {
  uncoveredUrl: (gallery: string, path: string) => url(gallery, 'uncovered', path),

  get: (gallery: string, path: string) => request(url(gallery, 'faces', path)),

  /** Without faces, go back to the ones that were found. */
  save: (gallery: string, path: string, sha256: string, faces: FaceBox[] | null) =>
    request(url(gallery, 'faces', path), {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sha256, faces }),
    }),
};
