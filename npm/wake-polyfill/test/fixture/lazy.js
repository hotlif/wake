export async function run(){const sorted=[2,1].toSorted();const groups=Object.groupBy(sorted,x=>x%2);const p=await Promise.allSettled([9]);return sorted.join(',')+':'+groups[0][0]+':'+p[0].value}
