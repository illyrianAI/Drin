use std::{hint::black_box, time::Instant};
fn main() {
 for (w,h) in [(1100,750),(1920,1080),(3840,2160)] {
  let mut buffer=vec![0x00ff_00ffu32;w*h];
  for run in 0..5 {
   let n=200;
   let mut times=[0.;2];
   for order in 0..2 {
    let cleared=(order+run)%2==1;
    let start=Instant::now();
    for _ in 0..n {
     let frame=black_box(buffer.as_mut_slice());
     if cleared {frame.fill(0);}
     black_box(frame);
    }
    times[usize::from(cleared)]=start.elapsed().as_secs_f64()*1000./n as f64;
   }
   println!("{w},{h},{run},{:.9},{:.9}",times[0],times[1]);
  }
 }
}
