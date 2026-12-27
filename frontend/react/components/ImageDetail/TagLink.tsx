interface TagLinkProps {
  tag: string;
  galleryUrl: string;
  className?: string;
}

export function TagLink({ tag, galleryUrl, className = 'tag' }: TagLinkProps) {
  return (
    <a className={className} href={`${galleryUrl}/_tag/${encodeURIComponent(tag)}`} title={`All images tagged ${tag}`}>
      {tag}
    </a>
  );
}

export function TagList({ tags, galleryUrl }: { tags: string[]; galleryUrl: string }) {
  if (tags.length === 0) return null;
  return (
    <div className="metadata-tags">
      <h4 className="metadata-header">Tags</h4>
      <div className="tags-container">
        {tags.map(tag => <TagLink key={tag} tag={tag} galleryUrl={galleryUrl} />)}
      </div>
    </div>
  );
}
