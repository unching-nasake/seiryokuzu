/** 海上補給可能な空き地の順位。最後の同点は選択順で決める。 */
export interface Bridge {
  x: number; y: number; index: number; cost: number; priority: number;
  distance: number; base: number;
}

function better(a: Bridge, b: Bridge) {
  return a.cost - b.cost || b.priority - a.priority || a.distance - b.distance ||
    a.base - b.base || a.index - b.index;
}

// 空間二分木。部分木の最大距離より遠い新領土は、その中の順位を変えない。
export class BridgeIndex {
  private left?: BridgeIndex;
  private right?: BridgeIndex;
  private minX = Infinity;
  private maxX = -Infinity;
  private minY = Infinity;
  private maxY = -Infinity;
  private maxDistance = -1;
  best?: Bridge;

  constructor(private points: Bridge[]) {
    for (const p of points) {
      this.minX = Math.min(this.minX, p.x);
      this.maxX = Math.max(this.maxX, p.x);
      this.minY = Math.min(this.minY, p.y);
      this.maxY = Math.max(this.maxY, p.y);
    }
    if (points.length > 12) {
      const axis = this.maxX - this.minX >= this.maxY - this.minY ? 'x' : 'y';
      points.sort((a,b) => a[axis] - b[axis]);
      const mid = points.length >>> 1;
      this.left = new BridgeIndex(points.slice(0, mid));
      this.right = new BridgeIndex(points.slice(mid));
      this.points = [];
    }
    this.refresh();
  }

  private refresh() {
    if (this.left && this.right) {
      const a = this.left.best, b = this.right.best;
      this.best = !a ? b : !b || better(a,b) <= 0 ? a : b;
      this.maxDistance = Math.max(this.left.maxDistance, this.right.maxDistance);
    } else {
      this.best = undefined;
      this.maxDistance = -1;
      for (const p of this.points) {
        if (!this.best || better(p, this.best) < 0) this.best = p;
        this.maxDistance = Math.max(this.maxDistance, p.distance);
      }
    }
  }

  acquire(x: number, y: number, radius: number) {
    const lower = Math.max(this.minX-x, x-this.maxX, this.minY-y, y-this.maxY, 0);
    if (lower > radius || (lower > 0 && lower >= this.maxDistance)) return;
    if (this.left && this.right) {
      this.left.acquire(x,y,radius);
      this.right.acquire(x,y,radius);
    } else {
      for (let i = this.points.length-1; i >= 0; i--) {
        const p = this.points[i];
        const d = Math.max(Math.abs(x-p.x), Math.abs(y-p.y));
        if (!d) this.points.splice(i, 1);
        else if (d < p.distance) p.distance = d;
      }
    }
    this.refresh();
  }
}
