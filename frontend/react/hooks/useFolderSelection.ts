import { useCallback, useEffect, useState } from 'react';

/** The folders that are selected in edit mode. The server renders them, so this
 * adds what they need to be selected. */
export function useFolderSelection(active: boolean): {
  selectedFolders: Set<string>;
  clearFolders: () => void;
} {
  const [selectedFolders, setSelectedFolders] = useState<Set<string>>(new Set());
  const clearFolders = useCallback(() => setSelectedFolders(new Set()), []);

  useEffect(() => {
    if (!active) return;
    const cleanups = folderItems().map((item) => {
      const path = item.dataset.folderPath!;
      const checkbox = document.createElement('div');
      checkbox.className = 'selection-checkbox';
      item.prepend(checkbox);
      item.classList.add('select-mode');
      item.setAttribute('role', 'checkbox');
      const toggle = (e: Event) => {
        e.preventDefault();
        setSelectedFolders((prev) => {
          const next = new Set(prev);
          if (!next.delete(path)) next.add(path);
          return next;
        });
      };
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key === ' ') toggle(e);
      };
      item.addEventListener('click', toggle);
      item.addEventListener('keydown', onKeyDown);
      return () => {
        checkbox.remove();
        item.classList.remove('select-mode', 'selected');
        item.removeAttribute('role');
        item.removeAttribute('aria-checked');
        item.removeEventListener('click', toggle);
        item.removeEventListener('keydown', onKeyDown);
      };
    });
    return () => cleanups.forEach((cleanup) => cleanup());
  }, [active]);

  useEffect(() => {
    if (!active) return;
    for (const item of folderItems()) {
      const selected = selectedFolders.has(item.dataset.folderPath!);
      item.classList.toggle('selected', selected);
      item.setAttribute('aria-checked', String(selected));
      item.querySelector('.selection-checkbox')!.textContent = selected ? '\u2713' : '';
    }
  }, [active, selectedFolders]);

  return { selectedFolders, clearFolders };
}

function folderItems(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>('.folder-item[data-folder-path]'));
}
