import { macosDownload } from '../links';

export function HeaderDownload() {
  return <a className="btn btn-primary btn-pill header-download" href={macosDownload} title="Requires GitHub access">Download</a>;
}
