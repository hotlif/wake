// This table has already passed shard identity and digest validation.
__wake__.slot=function(view,route) {
  var end=view.byteLength, n=view.getUint16(end-2,true);
  var runs=end-4-n*6, base=runs-view.getUint16(end-4,true);
  var lo=0, hi=n;
  while (lo<hi) {
    var mid=(lo+hi)>>>1;
    if (view.getUint32(runs+mid*6,true)<=route) lo=mid+1;
    else hi=mid;
  }
  var pos=runs+6*(lo-1);
  var index=base+view.getUint16(pos+4,true)+(route-view.getUint32(pos,true))/2;
  if (!lo || base<48 || index<base || index>=runs) throw new Error("wake: invalid shard hint");
  return view.getUint32(20,true)*256+view.getUint8(index);
};
