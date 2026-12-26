// The pictograms of Dawn's pages. Each is one <symbol> in index.html, drawn
// in the color of the words beside it and never read aloud: a name in text
// always stands next to it.
const svg='http://www.w3.org/2000/svg';

export function mark(name) {
  const picture=document.createElementNS(svg,'svg');
  picture.setAttribute('class','mark');
  picture.setAttribute('aria-hidden','true');
  const use=document.createElementNS(svg,'use');
  use.setAttribute('href','#mark-'+name);
  picture.append(use);
  return picture;
}
export const markup=name=>'<svg class="mark" aria-hidden="true"><use href="#mark-'+name+'"/></svg>';
