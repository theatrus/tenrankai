/** Leave out the "# Title" line that a description is stored with, for an
 * editor that has its own field for the title. Saving it again would repeat it. */
export function withoutTitleLine(markdown: string): string {
  const lines = markdown.trimStart().split('\n');
  return lines[0].trim().startsWith('# ') ? lines.slice(1).join('\n').trim() : markdown;
}
