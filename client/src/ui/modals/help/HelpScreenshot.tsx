import { useRef } from 'preact/hooks';

interface Props {
  src: string;
  alt: string;
  width: number;
  height: number;
  marks: [number, number, string][];
}

export function HelpScreenshot({ src, alt, width, height, marks }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const picture = (
    <span class="guide-frame">
      <img src={src} alt={alt} width={width} height={height} loading="lazy" />
      {marks.map(([x, y], i) => (
        <b key={i} aria-hidden="true" style={{ left: x + '%', top: y + '%' }}>{i + 1}</b>
      ))}
    </span>
  );
  return <figure class="guide-shot">
    <button type="button" aria-label={alt + 'を拡大'} onClick={() => dialog.current?.showModal()}>
      {picture}
      <span>＋ 拡大</span>
    </button>
    <figcaption><ol>{marks.map(([, , label]) => <li key={label}>{label}</li>)}</ol></figcaption>
    <dialog ref={dialog} aria-label={alt} onKeyDown={e => e.stopPropagation()}
      onClick={e => { if (e.target === dialog.current) dialog.current?.close(); }}>
      <button type="button" class="btn" onClick={() => dialog.current?.close()}>拡大を閉じる</button>
      {picture}
    </dialog>
  </figure>;
}
