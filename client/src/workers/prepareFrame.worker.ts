import { prepareFrame } from '../shared/timelapse/prepare';

self.onmessage = ({ data }: MessageEvent<Parameters<typeof prepareFrame>>) => {
  const [raw] = data;
  const frame = prepareFrame(...data);
  const transfer = [raw.buffer, frame.gpu.buffer];
  if (frame.owners) transfer.push(frame.owners.buffer);
  self.postMessage({ ...frame, raw }, { transfer });
};
