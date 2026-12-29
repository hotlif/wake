// Importer-local overflow is available before its factories can run.
__wake__.routes=function(encoded) {
  var hints=this.plan.hints, bytes=atob(encoded), p=0, id=0;
  function read() {
    var n=0, shift=0, b;
    do {
      b=bytes.charCodeAt(p++);
      n+=(b&127)*Math.pow(2,shift);
      shift+=7;
    } while (b&128);
    return n;
  }
  /* PACKED */
  // A zero prefix identifies a packed matrix. Read the column
  // descriptors and route runs once, before decoding the bit stream.
  if (bytes.charCodeAt(0)===0) {
    p++;
    var columns=[], runs=[];
    for (var c=read();c;c--) columns.push(read());
    for (var r=read();r;r--) runs.push([read(),read()]);
    var bit=p*8;
    function take(width) {
      var offset=bit>>>3;
      var pair=bytes.charCodeAt(offset) | (bytes.charCodeAt(offset+1)<<8);
      var value=(pair>>>(bit%8)) & ((1<<width)-1);
      bit+=width;
      return value;
    }
    // Keep just the row offsets and original bytes until import().
    // The lookup is synchronous, so all table requests still start together.
    function install(start,length) {
      var offsets=new Uint32Array(length);
      function lookup(id) {
        bit=offsets[(id-start)/2];
        var row=[];
        for (var col of columns) {
          if ((col&2) && !take(1)) continue;
          var width=(col>>>2)&15;
          row.push(width===9 ? -(col>>>6) : (col>>>6)*256+(take(width)<<(col&1)));
        }
        return row;
      }
      for (var i=0;i<length;i++) {
        offsets[i]=bit;
        hints[start+2*i]=lookup;
        for (var col of columns)
          if ((!(col&2) || take(1)) && ((col>>>2)&15)!==9) bit+=(col>>>2)&15;
      }
    }
    for (var run of runs) install(run[0],run[1]);
    return;
  }
  /* SPARSE */
  while (p<bytes.length) {
    var delta=read(), count=delta%2 ? read() : 1;
    id+=delta-delta%2;
    var ids=count ? [] : hints[read()];
    while (count--) ids.push(read());
    hints[id]=ids;
  }
  /* END */
};
