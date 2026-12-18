void main(){
          vec4 c=texture(image,uv);
          if(darkTheme) c.rgb=clamp((c.rgb*1.08-0.5)*1.08+0.5,0.0,1.0);
          else if(unavailable) c.rgb=vec3(dot(c.rgb,vec3(0.2126,0.7152,0.0722)));
          if(srgbTarget){
            vec3 rgb=max(c.rgb,vec3(0));
            c.rgb=mix(rgb/12.92,pow((rgb+0.055)/1.055,vec3(2.4)),step(vec3(0.04045),rgb));
          }
          color=vec4(c.rgb,c.a*(unavailable?0.35:1.0));
        }